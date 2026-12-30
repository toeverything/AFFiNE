//! A resumable move of a local workspace into a new cloud workspace.
//!
//! `Local -> PendingConfirmation -> Copying -> CatchingUp -> Switching -> Cloud`
//!
//! - `prepare_create` records the workspaces that the account already has and the initial
//!   root. The host stores that snapshot before it sends the create request. An unknown result
//!   keeps the move in `PendingConfirmation`. Each new writable workspace is a
//!   candidate until its root proves or disproves that it holds that seed. After an unknown
//!   result, the person can cancel the move and prepare a new request.
//! - `Copying` pushes the complete state of every document to its cloud address. Pages keep
//!   their IDs, so block IDs, connectors, and blob keys stay the same.
//! - `CatchingUp` pushes the documents that changed locally after their copy. The local
//!   workspace stays writable.
//! - `Switching` holds local writes, pushes the last changes, and waits for the server to
//!   confirm every document and every blob. Only then does it return a [`SwitchCommit`].
//!
//! The move never writes to the local workspace. A failure or a cancel before the commit
//! leaves the local workspace complete and writable. [`EnableCloud::snapshot`] and
//! [`EnableCloud::resume`] carry the move across a process restart.

mod create;
mod plan;
mod root_proof;
mod snapshot;

use std::collections::{BTreeMap, BTreeSet};

use affine_store::{
    AccountScope, DocAddress, LocalSeq, PeerFailureReason, PeerOperation, PeerSyncEvent, PushIntent,
};
use serde::{Deserialize, Serialize};

pub use plan::{
    CloudCopySource, NoReferences, ReferenceRewriter, SourceBlob, SourceDoc, SourceFuture,
    target_address,
};
use root_proof::target_covers_local;
pub use root_proof::{RootCheck, check_root, seed_root_update};
pub use snapshot::EnableCloudSnapshot;

use crate::{
    ClientError, ClientResult,
    remote::{BlobPort, BlobReceiptKind, DocumentPeer, PushUpdate, RemoteError},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EnableCloudPhase {
    Local,
    Preparing,
    /// A create request is about to go out, or its result is unknown.
    PendingConfirmation,
    Copying,
    CatchingUp,
    Switching,
    Cloud,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Confirmation {
    /// The catalog has no new writable workspace yet. The create result is still unknown.
    NotCreated,
    /// New writable workspaces exist. Read the root of each one and pass it to
    /// [`EnableCloud::verify_candidate_root`].
    UnverifiedCandidates(Vec<String>),
}

/// What the cloud workspace holds, read back before the switch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TargetView {
    /// Every document of the cloud workspace.
    pub docs: BTreeSet<DocAddress>,
    /// The current cloud root.
    pub root_update_v1: Vec<u8>,
    /// Full read-back updates for live documents other than the root, when available.
    pub doc_updates_v1: BTreeMap<DocAddress, Vec<u8>>,
}

/// The instruction to replace the local workspace entry with the cloud workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwitchCommit {
    pub scope: AccountScope,
    pub local_workspace_id: String,
    pub remote_workspace_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MigrationError {
    Push(String),
    Delete(PeerFailureReason),
    Blob(String),
    Account(RemoteError),
}

pub struct EnableCloud {
    phase: EnableCloudPhase,
    scope: AccountScope,
    local_workspace_id: String,
    name: String,
    /// The initial root that the create request carries. It proves the origin of a candidate.
    seed_root_v1: Option<Vec<u8>>,
    /// Only the instance that prepared the request can send it once.
    create_armed: bool,
    known_workspaces: BTreeSet<String>,
    /// New workspaces that a lost create request may have made.
    candidates: BTreeSet<String>,
    remote_workspace_id: Option<String>,
    /// The last sequence number per source key. Each target document counts densely from `1`.
    last_seq: BTreeMap<String, u64>,
    /// Source key and the version that the target has. `None` marks a copy that a restart
    /// left without a receipt: it goes again.
    copied: BTreeMap<String, Option<u64>>,
    /// Every push without its own commit receipt, by source key. A receipt settles only its
    /// own push.
    unconfirmed: BTreeSet<(String, u64)>,
    /// The source key of each target address that a push used.
    address_keys: BTreeMap<DocAddress, String>,
    /// Deletes that await a receipt, with the last push sequence each delete replaces.
    pending_deletes: BTreeMap<String, u64>,
    /// The deletes that went to the current peer.
    sent_deletes: BTreeSet<String>,
    uploaded_blobs: BTreeSet<String>,
    skipped_keys: BTreeSet<String>,
    /// Live pages whose read-back covered the local content, with the local version it covered.
    /// A later local write changes the version and voids the proof. A restart clears it.
    verified_docs: BTreeMap<String, u64>,
    /// A failure that stops the move until a cancel.
    failure: Option<MigrationError>,
    /// A failure that permits a retry. A later receipt clears it.
    retrying: Option<MigrationError>,
}

impl EnableCloud {
    pub fn new(
        scope: AccountScope,
        local_workspace_id: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            phase: EnableCloudPhase::Local,
            scope,
            local_workspace_id: local_workspace_id.into(),
            name: name.into(),
            seed_root_v1: None,
            create_armed: false,
            known_workspaces: BTreeSet::new(),
            candidates: BTreeSet::new(),
            remote_workspace_id: None,
            last_seq: BTreeMap::new(),
            copied: BTreeMap::new(),
            unconfirmed: BTreeSet::new(),
            address_keys: BTreeMap::new(),
            pending_deletes: BTreeMap::new(),
            sent_deletes: BTreeSet::new(),
            uploaded_blobs: BTreeSet::new(),
            skipped_keys: BTreeSet::new(),
            verified_docs: BTreeMap::new(),
            failure: None,
            retrying: None,
        }
    }

    pub fn phase(&self) -> &EnableCloudPhase {
        &self.phase
    }

    pub fn remote_workspace_id(&self) -> Option<&str> {
        self.remote_workspace_id.as_deref()
    }

    /// Local keys that belong to no migrated resource.
    pub fn skipped_keys(&self) -> &BTreeSet<String> {
        &self.skipped_keys
    }

    pub fn unconfirmed_pushes(&self) -> usize {
        self.unconfirmed.len()
    }

    /// Deletes that the target has not confirmed.
    pub fn pending_deletes(&self) -> usize {
        self.pending_deletes.len()
    }

    pub fn failure(&self) -> Option<&MigrationError> {
        self.failure.as_ref()
    }

    /// A failure that permits a retry. It never blocks the switch.
    pub fn retrying(&self) -> Option<&MigrationError> {
        self.retrying.as_ref()
    }

    fn require(&self, phases: &[EnableCloudPhase]) -> ClientResult<()> {
        if phases.contains(&self.phase) {
            Ok(())
        } else {
            Err(ClientError::Store(format!(
                "workspace upload cannot continue from {:?}",
                self.phase
            )))
        }
    }

    pub(super) fn ensure_not_failed(&self) -> ClientResult<()> {
        match &self.failure {
            None => Ok(()),
            Some(MigrationError::Account(err)) => Err(err.clone().into()),
            Some(failure) => Err(ClientError::Store(format!(
                "workspace upload stopped after a failure: {failure:?}"
            ))),
        }
    }

    fn remote_id(&self) -> ClientResult<String> {
        self.remote_workspace_id
            .clone()
            .ok_or_else(|| ClientError::Store("the cloud workspace does not exist".into()))
    }

    /// Push every document that the target does not have at its current version. The first
    /// call copies the whole workspace and moves to `CatchingUp`. Returns the number of
    /// documents pushed.
    pub async fn copy(
        &mut self,
        source: &mut dyn CloudCopySource,
        peer: &mut dyn DocumentPeer,
        rewriter: &mut dyn ReferenceRewriter,
        now_ms: i64,
    ) -> ClientResult<usize> {
        self.ensure_not_failed()?;
        self.require(&[
            EnableCloudPhase::Copying,
            EnableCloudPhase::CatchingUp,
            EnableCloudPhase::Switching,
        ])?;
        let remote_id = self.remote_id()?;
        let mut versions = source.doc_versions().await?;
        // The root goes first so that the server knows the pages before their bodies arrive.
        let local_workspace_id = &self.local_workspace_id;
        crate::sort_slice_by(&mut versions, |(a, _), (b, _)| {
            (a != local_workspace_id).cmp(&(b != local_workspace_id))
        });
        let live: BTreeSet<String> = versions.iter().map(|(key, _)| key.clone()).collect();
        self.delete_removed(peer, &live, &remote_id, now_ms)?;
        let mut pushed = 0;
        for (key, version) in versions {
            // A delete can discard queued pushes for the same address.
            if self.pending_deletes.contains_key(&key) {
                continue;
            }
            if self
                .copied
                .get(&key)
                .is_some_and(|copied| copied.is_some_and(|copied| copied >= version))
            {
                continue;
            }
            let Some(address) =
                target_address(&key, &self.local_workspace_id, &self.scope, &remote_id)
            else {
                self.skipped_keys.insert(key);
                continue;
            };
            let Some(doc) = source.read_doc(&key).await? else {
                continue;
            };
            let intent = if self.copied.get(&key).is_some_and(Option::is_some) {
                PushIntent::Update
            } else {
                PushIntent::Create
            };
            let rewrite =
                rewriter.rewrite(&key, &doc.update_v1, &self.local_workspace_id, &remote_id)?;
            self.push(peer, &key, address.clone(), doc.update_v1, intent, now_ms)?;
            if let Some(update) = rewrite {
                self.copied.insert(key.clone(), None);
                self.push(peer, &key, address, update, PushIntent::Update, now_ms)?;
            }
            self.copied.insert(key, Some(doc.version));
            pushed += 1;
        }
        if self.phase == EnableCloudPhase::Copying {
            self.phase = EnableCloudPhase::CatchingUp;
        }
        Ok(pushed)
    }

    /// Delete in the target every copied document that the local workspace no longer has,
    /// and send again the deletes that the current peer has not received.
    fn delete_removed(
        &mut self,
        peer: &mut dyn DocumentPeer,
        live: &BTreeSet<String>,
        remote_id: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        let removed: Vec<String> = self
            .copied
            .keys()
            .filter(|key| !live.contains(*key) && **key != self.local_workspace_id)
            .cloned()
            .collect();
        for key in removed {
            self.copied.remove(&key);
            self.verified_docs.remove(&key);
            let bound = self.last_seq.get(&key).copied().unwrap_or_default();
            self.pending_deletes.insert(key, bound);
        }
        for key in self.pending_deletes.keys() {
            if self.sent_deletes.contains(key) {
                continue;
            }
            let Some(address) =
                target_address(key, &self.local_workspace_id, &self.scope, remote_id)
            else {
                continue;
            };
            peer.delete(address.clone(), now_ms)?;
            self.address_keys.insert(address, key.clone());
            self.sent_deletes.insert(key.clone());
        }
        Ok(())
    }

    fn push(
        &mut self,
        peer: &mut dyn DocumentPeer,
        key: &str,
        address: DocAddress,
        update_v1: Vec<u8>,
        intent: PushIntent,
        now_ms: i64,
    ) -> ClientResult<()> {
        let seq = LocalSeq(
            self.last_seq
                .get(key)
                .copied()
                .unwrap_or(0)
                .saturating_add(1),
        );
        peer.push(
            PushUpdate {
                address: address.clone(),
                seq,
                update_v1,
                intent,
            },
            now_ms,
        )?;
        self.last_seq.insert(key.to_string(), seq.0);
        self.unconfirmed.insert((key.to_string(), seq.0));
        self.address_keys.insert(address, key.to_string());
        Ok(())
    }

    /// Upload every local blob that the target does not have, under the cloud workspace.
    pub async fn upload_blobs(
        &mut self,
        source: &mut dyn CloudCopySource,
        blobs: &mut dyn BlobPort,
    ) -> ClientResult<usize> {
        self.ensure_not_failed()?;
        self.require(&[EnableCloudPhase::CatchingUp, EnableCloudPhase::Switching])?;
        let remote_id = self.remote_id()?;
        let mut uploaded = 0;
        for key in source.blob_keys().await? {
            if self.uploaded_blobs.contains(&key) {
                continue;
            }
            let Some(blob) = source.read_blob(&key).await? else {
                continue;
            };
            if !affine_store::blob::matches_blob_sha256(&key, &blob.bytes) {
                let err = MigrationError::Blob(key.clone());
                self.failure = Some(err);
                return Err(ClientError::Store(format!(
                    "local blob `{key}` does not match its content hash"
                )));
            }
            let receipt = blobs
                .upload(&self.scope, &remote_id, &key, &blob.mime, blob.bytes)
                .await?;
            if receipt.scope != self.scope
                || receipt.workspace_id != remote_id
                || receipt.key != key
                || receipt.kind != BlobReceiptKind::Uploaded
            {
                return Err(
                    RemoteError::Protocol("blob receipt does not match the upload".into()).into(),
                );
            }
            self.uploaded_blobs.insert(key);
            uploaded += 1;
        }
        Ok(uploaded)
    }

    /// Settle commit receipts from the target peer. A revoked permission or an expired session
    /// stops the move; a cancel then keeps the local workspace.
    pub fn on_peer_events(&mut self, events: &[PeerSyncEvent]) {
        for event in events {
            match event {
                PeerSyncEvent::Committed { receipt, .. } => {
                    if let Some(key) = self.address_keys.get(&receipt.address) {
                        self.unconfirmed.remove(&(key.clone(), receipt.seq.0));
                    }
                }
                PeerSyncEvent::Deleted { addresses } => {
                    for address in addresses {
                        if let Some(key) = self.address_keys.get(address)
                            && let Some(bound) = self.pending_deletes.remove(key)
                        {
                            self.sent_deletes.remove(key);
                            self.unconfirmed
                                .retain(|(pushed, seq)| pushed != key || *seq > bound);
                        }
                    }
                }
                PeerSyncEvent::PermissionRevoked { .. } => {
                    self.failure = Some(MigrationError::Account(RemoteError::PermissionRevoked));
                }
                PeerSyncEvent::AuthRequired { .. } => {
                    self.failure = Some(MigrationError::Account(RemoteError::SessionExpired));
                }
                PeerSyncEvent::RequestFailed {
                    operation,
                    address: Some(address),
                    reason,
                } => {
                    let Some(key) = self.address_keys.get(address) else {
                        continue;
                    };
                    let err = match operation {
                        PeerOperation::Delete if self.pending_deletes.contains_key(key) => {
                            MigrationError::Delete(reason.clone())
                        }
                        PeerOperation::Push
                            if self.unconfirmed.iter().any(|(pushed, _)| pushed == key) =>
                        {
                            MigrationError::Push(format!("{reason:?}"))
                        }
                        _ => continue,
                    };
                    match reason {
                        PeerFailureReason::TransientNetwork
                        | PeerFailureReason::RateLimited { .. } => {
                            if self.failure.is_none() {
                                if *operation == PeerOperation::Delete {
                                    self.sent_deletes.remove(key);
                                }
                                self.retrying = Some(err);
                            }
                        }
                        PeerFailureReason::QuotaExceeded
                        | PeerFailureReason::ReadOnly
                        | PeerFailureReason::Protocol => {
                            self.retrying = None;
                            self.failure = Some(err);
                        }
                    }
                }
                _ => {}
            }
        }
        if self.unconfirmed.is_empty() && self.pending_deletes.is_empty() {
            self.retrying = None;
        }
    }

    /// Hold local writes and push the last changes. The commit follows when every receipt is in.
    pub async fn begin_switch(
        &mut self,
        source: &mut dyn CloudCopySource,
        peer: &mut dyn DocumentPeer,
        blobs: &mut dyn BlobPort,
        rewriter: &mut dyn ReferenceRewriter,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.ensure_not_failed()?;
        self.require(&[EnableCloudPhase::CatchingUp])?;
        source.set_write_fence(true).await?;
        self.phase = EnableCloudPhase::Switching;
        let drained = match self.copy(source, peer, rewriter, now_ms).await {
            Ok(_) => self.upload_blobs(source, blobs).await,
            Err(err) => Err(err),
        };
        if let Err(err) = drained {
            self.release_switch(source).await?;
            return Err(err);
        }
        Ok(())
    }

    /// Return the switch instruction once every document, delete, and blob is durable on the
    /// server and the read-back `target` shows it: every live document, no deleted one, and a
    /// root that holds the local root. A document that changed after the fence blocks it.
    /// Each live page needs a full read-back that covers its local content once per local
    /// version: an earlier call can prove some pages and a later call the rest. A read-back
    /// that does not cover the page voids its earlier proof.
    pub async fn try_commit(
        &mut self,
        source: &mut dyn CloudCopySource,
        target: &TargetView,
    ) -> ClientResult<Option<SwitchCommit>> {
        self.require(&[EnableCloudPhase::Switching])?;
        let remote_id = self.remote_id()?;
        // Void every proof that this read-back contradicts before any step that can fail, so
        // that an error on one page never keeps a stale proof of another. A proof stays only
        // for a page that the target still lists and that this read-back leaves out.
        self.verified_docs.retain(|key, _| {
            !self.skipped_keys.contains(key)
                && target_address(key, &self.local_workspace_id, &self.scope, &remote_id)
                    .is_some_and(|address| {
                        target.docs.contains(&address)
                            && !target.doc_updates_v1.contains_key(&address)
                    })
        });
        if self.failure.is_some()
            || !self.unconfirmed.is_empty()
            || !self.pending_deletes.is_empty()
        {
            return Ok(None);
        }
        let versions = source.doc_versions().await?;
        // A proof belongs to a copied live page at its current version. A page deleted and
        // created again, or written after its proof, starts without one.
        self.verified_docs.retain(|key, proved| {
            key != &self.local_workspace_id
                && versions.iter().any(|(live, version)| {
                    live == key
                        && version == proved
                        && self
                            .copied
                            .get(key)
                            .is_some_and(|copied| copied.is_some_and(|copied| copied >= *version))
                })
        });
        // Take every page proof of this read-back before the answer, so that no page waits
        // for another.
        let mut ready = true;
        for (key, version) in versions {
            if self.skipped_keys.contains(&key) {
                continue;
            }
            let copied = self
                .copied
                .get(&key)
                .is_some_and(|copied| copied.is_some_and(|copied| copied >= version));
            let Some(address) =
                target_address(&key, &self.local_workspace_id, &self.scope, &remote_id)
            else {
                ready &= copied;
                continue;
            };
            if key == self.local_workspace_id {
                ready &= copied && target.docs.contains(&address);
                continue;
            }
            // A read-back of a page that the target does not list proves nothing.
            if !copied || !target.docs.contains(&address) {
                ready = false;
                continue;
            }
            match target.doc_updates_v1.get(&address) {
                Some(update) => {
                    let proved = match source.read_doc(&key).await? {
                        Some(local) if local.version == version => {
                            target_covers_local(update, &local.update_v1)?
                        }
                        _ => false,
                    };
                    if proved {
                        self.verified_docs.insert(key, version);
                    } else {
                        ready = false;
                    }
                }
                None => ready &= self.verified_docs.get(&key) == Some(&version),
            }
        }
        if !ready {
            return Ok(None);
        }
        // A deleted document must stay deleted in the target.
        let resurrected = self
            .address_keys
            .iter()
            .any(|(address, key)| !self.copied.contains_key(key) && target.docs.contains(address));
        if resurrected {
            return Ok(None);
        }
        // The target root must hold the current local root.
        let local_root = source
            .read_doc(&self.local_workspace_id)
            .await?
            .map(|doc| doc.update_v1)
            .unwrap_or_default();
        if !target_covers_local(&target.root_update_v1, &local_root)? {
            return Ok(None);
        }
        for key in source.blob_keys().await? {
            if !self.uploaded_blobs.contains(&key) {
                return Ok(None);
            }
        }
        self.phase = EnableCloudPhase::Cloud;
        Ok(Some(SwitchCommit {
            scope: self.scope.clone(),
            local_workspace_id: self.local_workspace_id.clone(),
            remote_workspace_id: remote_id,
        }))
    }

    /// Release the write fence after the host applied the [`SwitchCommit`]. The fence holds
    /// until then, so no write reaches the local workspace after its last copy.
    pub async fn release_after_commit(
        &mut self,
        source: &mut dyn CloudCopySource,
    ) -> ClientResult<()> {
        self.require(&[EnableCloudPhase::Cloud])?;
        source.set_write_fence(false).await
    }

    /// Release the write fence and return to `CatchingUp`, for example after a failed push.
    pub async fn release_switch(&mut self, source: &mut dyn CloudCopySource) -> ClientResult<()> {
        self.require(&[EnableCloudPhase::Switching])?;
        source.set_write_fence(false).await?;
        self.phase = EnableCloudPhase::CatchingUp;
        Ok(())
    }

    /// Stop the move. The local workspace stays as it was. Returns the cloud workspace that the
    /// move created, if any, so that the host can offer to delete it.
    pub async fn cancel(
        &mut self,
        source: &mut dyn CloudCopySource,
    ) -> ClientResult<Option<String>> {
        if self.phase == EnableCloudPhase::Cloud {
            return Err(ClientError::Store(
                "the workspace already moved to the cloud".into(),
            ));
        }
        if self.phase == EnableCloudPhase::Switching {
            source.set_write_fence(false).await?;
        }
        self.phase = EnableCloudPhase::Local;
        self.copied.clear();
        self.unconfirmed.clear();
        self.last_seq.clear();
        self.address_keys.clear();
        self.candidates.clear();
        self.pending_deletes.clear();
        self.sent_deletes.clear();
        self.uploaded_blobs.clear();
        self.skipped_keys.clear();
        self.verified_docs.clear();
        self.seed_root_v1 = None;
        self.create_armed = false;
        self.failure = None;
        self.retrying = None;
        Ok(self.remote_workspace_id.take())
    }
}

#[cfg(test)]
mod tests {
    use affine_store::{
        CommitReceipt, DocRoute, WorkspaceResource, blob::compute_blob_key,
        workspace_db::WorkspaceRootDoc,
    };

    use super::*;
    use crate::{
        remote::RemoteWorkspace,
        test_ports::{
            CreateOutcome, MemoryBlobs, MemoryCatalog, MemorySource, PeerCall, RecordingPeer,
            block_on, scope,
        },
    };

    fn root_of(workspace_id: &str, client_id: u64) -> Vec<u8> {
        let mut root = WorkspaceRootDoc::new(workspace_id, client_id);
        root.initialize_meta().unwrap();
        root.encode_update_v1().unwrap()
    }

    /// A valid document update that holds `text`, written by `client_id`.
    fn doc_of(text: &str, client_id: u64) -> Vec<u8> {
        let doc = y_octo::DocOptions::from_identity(client_id, "doc".into()).build();
        doc.get_or_create_text("body")
            .unwrap()
            .insert(0, text)
            .unwrap();
        doc.encode_update_v1().unwrap()
    }

    /// A local edit of `key`: it adds `text` under a new client and raises the version.
    fn edit(source: &mut MemorySource, key: &str, text: &str, client_id: u64) {
        assert!(!source.fenced, "the fence holds local writes");
        let doc = source.docs.get_mut(key).unwrap();
        let mut merged = y_octo::DocOptions::from_identity(client_id, "doc".into()).build();
        merged.apply_update_from_binary_v1(&doc.update_v1).unwrap();
        merged
            .apply_update_from_binary_v1(&doc_of(text, client_id))
            .unwrap();
        doc.update_v1 = merged.encode_update_v1().unwrap();
        doc.version += 1;
    }

    fn source() -> MemorySource {
        let mut source = MemorySource {
            workspace_id: "local-ws".into(),
            ..Default::default()
        };
        for key in [
            "page-1",
            "db$folders",
            "userdata$__local__$favorite",
            "userdata$bob$favorite",
        ] {
            source.write(key, &doc_of(key, 7));
        }
        source.write("local-ws", &root_of("local-ws", 4242));
        source.blobs.insert(
            compute_blob_key(b"png"),
            SourceBlob {
                mime: "image/png".into(),
                bytes: b"png".to_vec(),
            },
        );
        source
    }

    fn workspace(id: &str, read_only: bool) -> RemoteWorkspace {
        RemoteWorkspace {
            id: id.into(),
            name: id.into(),
            read_only,
        }
    }

    fn calls(peer: &RecordingPeer) -> (Vec<(DocAddress, u64)>, Vec<DocAddress>) {
        let mut pushes = Vec::new();
        let mut deletes = Vec::new();
        for call in peer.take_calls() {
            match call {
                PeerCall::Push(address, seq) => pushes.push((address, seq)),
                PeerCall::Delete(address) => deletes.push(address),
                _ => {}
            }
        }
        (pushes, deletes)
    }

    fn pushes(peer: &RecordingPeer) -> Vec<(DocAddress, u64)> {
        calls(peer).0
    }

    fn committed(pushes: &[(DocAddress, u64)]) -> Vec<PeerSyncEvent> {
        pushes
            .iter()
            .map(|(address, seq)| PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address: address.clone(),
                    seq: LocalSeq(*seq),
                },
                timestamp_ms: 1,
            })
            .collect()
    }

    /// The read-back of a target that holds every pushed document, the local root, and the
    /// full local content of every other pushed document.
    fn target(pushed: &[(DocAddress, u64)], source: &MemorySource) -> TargetView {
        let docs: BTreeSet<DocAddress> =
            pushed.iter().map(|(address, _)| address.clone()).collect();
        let doc_updates_v1 = source
            .docs
            .iter()
            .filter(|(key, _)| *key != "local-ws")
            .filter_map(|(key, doc)| {
                let address = target_address(key, "local-ws", &scope("alice"), "cloud-1")?;
                docs.contains(&address)
                    .then(|| (address, doc.update_v1.clone()))
            })
            .collect();
        TargetView {
            docs,
            root_update_v1: source.docs["local-ws"].update_v1.clone(),
            doc_updates_v1,
        }
    }

    fn page(remote: &str, id: &str) -> DocAddress {
        DocAddress {
            scope: scope("alice"),
            route: DocRoute::Workspace {
                id: remote.into(),
                resource: WorkspaceResource::Page(id.into()),
            },
        }
    }

    #[test]
    fn upload_switches_only_after_every_receipt_and_never_writes_the_local_workspace() {
        let alice = scope("alice");
        let mut source = source();
        let before = source.docs.clone();
        let mut catalog = MemoryCatalog::default();
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut blobs = MemoryBlobs::default();
        let mut migration = EnableCloud::new(alice.clone(), "local-ws", "Notes");
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();

        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        assert_eq!(migration.phase(), &EnableCloudPhase::Copying);
        assert_eq!(migration.remote_workspace_id(), Some("cloud-1"));

        let copied = block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1));
        assert_eq!(copied, Ok(4));
        assert_eq!(migration.phase(), &EnableCloudPhase::CatchingUp);
        assert_eq!(
            migration.skipped_keys().iter().collect::<Vec<_>>(),
            vec!["userdata$bob$favorite"]
        );
        let first = pushes(&recorder);
        let resources: Vec<_> = first
            .iter()
            .map(|(address, _)| match &address.route {
                DocRoute::Workspace { id, resource } => {
                    assert_eq!(id, "cloud-1");
                    resource.clone()
                }
                DocRoute::Userspace { .. } => panic!("user space in a workspace copy"),
            })
            .collect();
        assert_eq!(resources[0], WorkspaceResource::Root);
        assert!(resources.contains(&WorkspaceResource::UserFavorite));
        assert!(resources.contains(&WorkspaceResource::Page("page-1".into())));

        // The local workspace stays writable while the copy catches up.
        edit(&mut source, "page-1", "+edit", 8);
        let edited = source.docs["page-1"].clone();
        assert_eq!(
            block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 2)),
            Ok(1)
        );
        let catch_up = pushes(&recorder);
        assert_eq!(catch_up.len(), 1);

        block_on(migration.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 3))
            .unwrap();
        assert!(source.fenced);
        assert_eq!(blobs.stored.len(), 1);
        let view = target(&first, &source);
        assert_eq!(block_on(migration.try_commit(&mut source, &view)), Ok(None));

        // Each target document numbers its pushes from 1. The receipt of the catch-up push
        // arrives first and settles only that push, not the copy before it.
        assert!(first.iter().all(|(_, seq)| *seq == 1));
        assert_eq!(catch_up[0].1, 2);
        migration.on_peer_events(&committed(&catch_up));
        assert_eq!(migration.unconfirmed_pushes(), first.len());
        assert_eq!(block_on(migration.try_commit(&mut source, &view)), Ok(None));
        migration.on_peer_events(&committed(&first));

        // A read-back that lacks a document or the local root holds the switch.
        let mut partial = view.clone();
        partial.docs.remove(&page("cloud-1", "page-1"));
        let foreign_root = TargetView {
            root_update_v1: root_of("other", 99),
            ..view.clone()
        };
        for incomplete in [partial, foreign_root] {
            assert_eq!(
                block_on(migration.try_commit(&mut source, &incomplete)),
                Ok(None)
            );
        }
        let commit = block_on(migration.try_commit(&mut source, &view)).unwrap();
        assert_eq!(
            commit,
            Some(SwitchCommit {
                scope: alice,
                local_workspace_id: "local-ws".into(),
                remote_workspace_id: "cloud-1".into(),
            })
        );
        assert_eq!(migration.phase(), &EnableCloudPhase::Cloud);
        let mut expected = before;
        expected.insert("page-1".into(), edited);
        assert_eq!(source.docs, expected);
    }

    #[test]
    fn a_lost_create_is_found_by_its_root_and_never_repeated() {
        let mut catalog = MemoryCatalog {
            workspaces: vec![workspace("older", false)],
            create_results: vec![CreateOutcome::CreatedButLost].into(),
            ..Default::default()
        };
        let mut source = source();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        assert_eq!(
            block_on(migration.create_remote(&mut catalog, &mut source)),
            Err(ClientError::Remote(RemoteError::TransientNetwork))
        );
        assert_eq!(migration.phase(), &EnableCloudPhase::PendingConfirmation);
        assert!(block_on(migration.create_remote(&mut catalog, &mut source)).is_err());
        // A read-only workspace shared meanwhile is never a candidate.
        catalog.workspaces.push(workspace("shared", true));
        assert_eq!(
            block_on(migration.confirm_pending(&mut catalog)),
            Ok(Confirmation::UnverifiedCandidates(vec!["cloud-1".into()]))
        );
        assert!(migration.verify_candidate_root("older", &[]).is_err());

        // The server lists the workspace before it wrote the root: the candidate stays.
        for empty in [&[][..], &[0, 0][..]] {
            assert_eq!(
                migration.verify_candidate_root("cloud-1", empty),
                Ok(RootCheck::PendingRoot)
            );
            assert_eq!(migration.phase(), &EnableCloudPhase::PendingConfirmation);
        }
        assert!(block_on(migration.create_remote(&mut catalog, &mut source)).is_err());
        let root = catalog.roots["cloud-1"].clone();
        assert_eq!(
            migration.verify_candidate_root("cloud-1", &root),
            Ok(RootCheck::Matched)
        );
        assert_eq!(migration.phase(), &EnableCloudPhase::Copying);
        assert_eq!(migration.remote_workspace_id(), Some("cloud-1"));
        assert_eq!(catalog.creates, 1);
    }

    #[test]
    fn a_workspace_of_another_device_does_not_match_the_create_seed() {
        // Two devices restored the same backup and move it at the same time.
        let mut catalog = MemoryCatalog {
            create_results: vec![CreateOutcome::CreatedButLost, CreateOutcome::Created].into(),
            ..Default::default()
        };
        let (mut source_a, mut source_b) = (source(), source());
        let mut device_a = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        let mut device_b = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        block_on(device_a.prepare_create(&mut catalog, &mut source_a)).unwrap();
        block_on(device_b.prepare_create(&mut catalog, &mut source_b)).unwrap();
        assert!(block_on(device_a.create_remote(&mut catalog, &mut source_a)).is_err());
        block_on(device_b.create_remote(&mut catalog, &mut source_b)).unwrap();
        assert_eq!(device_b.remote_workspace_id(), Some("cloud-2"));

        assert_eq!(
            block_on(device_a.confirm_pending(&mut catalog)),
            Ok(Confirmation::UnverifiedCandidates(vec![
                "cloud-1".into(),
                "cloud-2".into()
            ]))
        );
        let root_2 = catalog.roots["cloud-2"].clone();
        assert_eq!(
            device_a.verify_candidate_root("cloud-2", &root_2),
            Ok(RootCheck::Foreign)
        );
        assert_eq!(device_a.phase(), &EnableCloudPhase::PendingConfirmation);
        let root_1 = catalog.roots["cloud-1"].clone();
        assert_eq!(
            device_a.verify_candidate_root("cloud-1", &root_1),
            Ok(RootCheck::Matched)
        );
        assert_eq!(device_a.remote_workspace_id(), Some("cloud-1"));
    }

    #[test]
    fn a_terminal_create_failure_requires_cancel_before_another_request() {
        for (error, terminal) in [
            (RemoteError::QuotaExceeded, true),
            (
                RemoteError::RateLimited {
                    retry_after_ms: Some(100),
                },
                false,
            ),
        ] {
            let mut catalog = MemoryCatalog {
                create_results: vec![CreateOutcome::Fail(error.clone())].into(),
                ..Default::default()
            };
            let mut source = source();
            let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
            block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
            assert_eq!(
                block_on(migration.create_remote(&mut catalog, &mut source)),
                Err(ClientError::Remote(error.clone()))
            );
            assert_eq!(migration.phase(), &EnableCloudPhase::Preparing);
            let failure = MigrationError::Account(error.clone());
            assert_eq!(migration.failure(), terminal.then_some(&failure));
            assert_eq!(catalog.creates, 1);

            if terminal {
                let expected = ClientError::Remote(error);
                assert_eq!(
                    block_on(migration.prepare_create(&mut catalog, &mut source)).as_ref(),
                    Err(&expected)
                );
                assert_eq!(
                    block_on(migration.create_remote(&mut catalog, &mut source)).as_ref(),
                    Err(&expected)
                );
                assert_eq!(
                    block_on(migration.confirm_pending(&mut catalog)).as_ref(),
                    Err(&expected)
                );
                assert_eq!(
                    migration.verify_candidate_root("cloud-1", &[]).as_ref(),
                    Err(&expected)
                );
                assert_eq!(migration.adopt("cloud-1").as_ref(), Err(&expected));
                assert_eq!(catalog.creates, 1);
                assert_eq!(block_on(migration.cancel(&mut source)), Ok(None));
            }

            block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
            block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
            assert_eq!(catalog.creates, 2);
            let peer = RecordingPeer::default();
            assert_eq!(
                block_on(migration.copy(&mut source, &mut peer.handle(), &mut NoReferences, 101)),
                Ok(4)
            );
        }
    }

    #[test]
    fn a_saved_local_move_cannot_send_a_create_request() {
        let mut catalog = MemoryCatalog::default();
        let mut source = source();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        let saved = migration.snapshot();
        let mut resumed = EnableCloud::resume(saved, &source).unwrap();

        for flow in [&mut migration, &mut resumed] {
            assert!(matches!(
                block_on(flow.create_remote(&mut catalog, &mut source)),
                Err(ClientError::Store(_))
            ));
            assert_eq!(flow.phase(), &EnableCloudPhase::Local);
        }
        assert_eq!(catalog.creates, 0);
        assert!(catalog.workspaces.is_empty());
    }

    #[test]
    fn a_restarted_move_confirms_a_lost_create_even_when_the_catalog_lags() {
        for visibility_lags in [false, true] {
            let mut catalog = MemoryCatalog {
                create_results: vec![CreateOutcome::CreatedButLost].into(),
                ..Default::default()
            };
            let mut source = source();
            let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
            let saved = block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
            assert_eq!(saved.phase, EnableCloudPhase::PendingConfirmation);
            let saved = serde_json::to_vec(&saved).unwrap();
            assert_eq!(
                block_on(migration.create_remote(&mut catalog, &mut source)),
                Err(ClientError::Remote(RemoteError::TransientNetwork))
            );
            drop(migration);

            let mut resumed =
                EnableCloud::resume(serde_json::from_slice(&saved).unwrap(), &source).unwrap();
            let hidden = visibility_lags.then(|| catalog.workspaces.pop().unwrap());
            let expected = if visibility_lags {
                Confirmation::NotCreated
            } else {
                Confirmation::UnverifiedCandidates(vec!["cloud-1".into()])
            };
            assert_eq!(
                block_on(resumed.confirm_pending(&mut catalog)),
                Ok(expected)
            );
            assert_eq!(resumed.phase(), &EnableCloudPhase::PendingConfirmation);
            assert!(block_on(resumed.create_remote(&mut catalog, &mut source)).is_err());
            assert!(block_on(resumed.prepare_create(&mut catalog, &mut source)).is_err());
            assert_eq!(catalog.creates, 1);

            catalog.workspaces.extend(hidden);
            assert_eq!(
                block_on(resumed.confirm_pending(&mut catalog)),
                Ok(Confirmation::UnverifiedCandidates(vec!["cloud-1".into()]))
            );
            assert_eq!(
                resumed.verify_candidate_root("cloud-1", &catalog.roots["cloud-1"]),
                Ok(RootCheck::Matched)
            );
            assert_eq!(resumed.remote_workspace_id(), Some("cloud-1"));
        }
    }

    #[test]
    fn a_legacy_preparing_snapshot_requires_confirmation_or_cancel() {
        for cancel_first in [false, true] {
            let mut catalog = MemoryCatalog {
                create_results: vec![CreateOutcome::CreatedButLost].into(),
                ..Default::default()
            };
            let mut source = source();
            let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
            block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
            assert_eq!(
                block_on(migration.create_remote(&mut catalog, &mut source)),
                Err(ClientError::Remote(RemoteError::TransientNetwork))
            );

            // The old host stored this phase when the catalog did not list the new workspace.
            let mut legacy = serde_json::to_value(migration.snapshot()).unwrap();
            legacy["phase"] = "preparing".into();
            legacy
                .as_object_mut()
                .unwrap()
                .remove("pendingDeleteBounds");
            assert!(legacy["seedRootV1"].is_array());
            assert!(legacy["remoteWorkspaceId"].is_null());

            let legacy_json = serde_json::to_vec(&legacy).unwrap();
            let snapshot = serde_json::from_slice(&legacy_json).unwrap();
            let mut resumed = EnableCloud::resume(snapshot, &source).unwrap();
            assert_eq!(resumed.phase(), &EnableCloudPhase::PendingConfirmation);
            assert!(block_on(resumed.prepare_create(&mut catalog, &mut source)).is_err());
            assert!(block_on(resumed.create_remote(&mut catalog, &mut source)).is_err());
            assert_eq!(catalog.creates, 1);

            if cancel_first {
                assert_eq!(block_on(resumed.cancel(&mut source)), Ok(None));
                assert_eq!(resumed.phase(), &EnableCloudPhase::Local);
                block_on(resumed.prepare_create(&mut catalog, &mut source)).unwrap();
                block_on(resumed.create_remote(&mut catalog, &mut source)).unwrap();
                assert_eq!(resumed.remote_workspace_id(), Some("cloud-2"));
                assert_eq!(catalog.creates, 2);
            } else {
                assert_eq!(
                    block_on(resumed.confirm_pending(&mut catalog)),
                    Ok(Confirmation::UnverifiedCandidates(vec!["cloud-1".into()]))
                );
                assert_eq!(
                    resumed.verify_candidate_root("cloud-1", &catalog.roots["cloud-1"]),
                    Ok(RootCheck::Matched)
                );
                assert_eq!(resumed.phase(), &EnableCloudPhase::Copying);
                assert_eq!(resumed.remote_workspace_id(), Some("cloud-1"));
                assert_eq!(catalog.creates, 1);
            }
        }
    }

    #[test]
    fn ruling_out_a_foreign_workspace_does_not_allow_a_new_create_until_cancel() {
        let mut catalog = MemoryCatalog {
            create_results: vec![CreateOutcome::Fail(RemoteError::TransientNetwork)].into(),
            ..Default::default()
        };
        let mut source = source();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        assert!(block_on(migration.create_remote(&mut catalog, &mut source)).is_err());
        catalog.workspaces.push(workspace("other", false));
        block_on(migration.confirm_pending(&mut catalog)).unwrap();
        assert_eq!(
            migration.verify_candidate_root("other", &root_of("other", 99)),
            Ok(RootCheck::Foreign)
        );
        assert_eq!(migration.phase(), &EnableCloudPhase::PendingConfirmation);
        assert!(block_on(migration.create_remote(&mut catalog, &mut source)).is_err());
        assert_eq!(catalog.creates, 1);

        assert_eq!(block_on(migration.cancel(&mut source)), Ok(None));
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        assert_eq!(migration.remote_workspace_id(), Some("cloud-2"));
    }

    #[test]
    fn a_restarted_process_sends_unconfirmed_copies_again_to_its_new_peer() {
        let mut source = source();
        let mut catalog = MemoryCatalog::default();
        let old_peer = RecordingPeer::default();
        let mut blobs = MemoryBlobs::default();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        block_on(migration.copy(&mut source, &mut old_peer.handle(), &mut NoReferences, 1))
            .unwrap();
        let first = pushes(&old_peer);
        migration.on_peer_events(&committed(&first[..2]));

        let saved = serde_json::to_string(&migration.snapshot()).unwrap();
        drop(migration);
        let other = MemorySource {
            workspace_id: "another-ws".into(),
            ..Default::default()
        };
        let snapshot: EnableCloudSnapshot = serde_json::from_str(&saved).unwrap();
        assert!(EnableCloud::resume(snapshot.clone(), &other).is_err());
        let mut resumed = EnableCloud::resume(snapshot, &source).unwrap();
        assert_eq!(resumed.phase(), &EnableCloudPhase::CatchingUp);
        assert_eq!(resumed.remote_workspace_id(), Some("cloud-1"));
        assert_eq!(resumed.unconfirmed_pushes(), 0);

        // The new peer gets only the copies without a receipt, with new sequence numbers.
        // Version 0 is a valid source version and never hides such a copy.
        for doc in source.docs.values_mut() {
            doc.version = 0;
        }
        let new_peer = RecordingPeer::default();
        let mut peer = new_peer.handle();
        assert_eq!(
            block_on(resumed.copy(&mut source, &mut peer, &mut NoReferences, 2)),
            Ok(first.len() - 2)
        );
        let again = pushes(&new_peer);
        let expected: Vec<_> = first[2..]
            .iter()
            .map(|(address, seq)| (address.clone(), seq + 1))
            .collect();
        assert_eq!(again, expected);
        block_on(resumed.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 3))
            .unwrap();
        resumed.on_peer_events(&committed(&again));
        let view = target(&first, &source);
        let commit = block_on(resumed.try_commit(&mut source, &view)).unwrap();
        assert_eq!(
            commit.map(|c| c.remote_workspace_id),
            Some("cloud-1".to_string())
        );
        assert_eq!(catalog.creates, 1);
    }

    #[test]
    fn a_page_deleted_during_the_move_is_deleted_in_the_target_before_the_switch() {
        let mut source = source();
        let mut catalog = MemoryCatalog::default();
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut blobs = MemoryBlobs::default();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
        let first = pushes(&recorder);
        let deleted = page("cloud-1", "page-1");
        migration.on_peer_events(&committed(
            &first
                .iter()
                .filter(|(address, _)| address != &deleted)
                .cloned()
                .collect::<Vec<_>>(),
        ));
        assert_eq!(migration.unconfirmed_pushes(), 1);

        source.docs.remove("page-1");
        block_on(migration.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 2))
            .unwrap();
        assert_eq!(calls(&recorder), (Vec::new(), vec![deleted.clone()]));
        assert_eq!(migration.pending_deletes(), 1);
        let mut view = target(&first, &source);
        assert_eq!(block_on(migration.try_commit(&mut source, &view)), Ok(None));

        // A restart before the receipt sends the delete again to the new peer.
        for old_snapshot in [false, true] {
            let mut saved = serde_json::to_value(migration.snapshot()).unwrap();
            if old_snapshot {
                saved.as_object_mut().unwrap().remove("pendingDeleteBounds");
            }
            let mut resumed =
                EnableCloud::resume(serde_json::from_value(saved).unwrap(), &source).unwrap();
            let new_peer = RecordingPeer::default();
            block_on(resumed.copy(&mut source, &mut new_peer.handle(), &mut NoReferences, 3))
                .unwrap();
            assert_eq!(calls(&new_peer), (Vec::new(), vec![deleted.clone()]));
        }

        migration.on_peer_events(&[PeerSyncEvent::Deleted {
            addresses: vec![deleted.clone()],
        }]);
        assert_eq!(migration.pending_deletes(), 0);
        assert_eq!(migration.unconfirmed_pushes(), 0);
        // A read-back that still shows the deleted page holds the switch.
        assert_eq!(block_on(migration.try_commit(&mut source, &view)), Ok(None));
        view.docs.remove(&deleted);
        assert!(
            block_on(migration.try_commit(&mut source, &view))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_transient_delete_failure_sends_the_delete_again() {
        for reason in [
            PeerFailureReason::TransientNetwork,
            PeerFailureReason::RateLimited {
                retry_after_ms: Some(100),
            },
        ] {
            let mut source = source();
            let mut catalog = MemoryCatalog::default();
            let recorder = RecordingPeer::default();
            let mut peer = recorder.handle();
            let mut blobs = MemoryBlobs::default();
            let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
            block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
            block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
            block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
            let first = pushes(&recorder);
            let deleted = page("cloud-1", "page-1");
            migration.on_peer_events(&committed(&first));
            source.docs.remove("page-1");

            block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 2)).unwrap();
            assert_eq!(calls(&recorder), (Vec::new(), vec![deleted.clone()]));
            migration.on_peer_events(&[PeerSyncEvent::RequestFailed {
                operation: PeerOperation::Delete,
                address: Some(deleted.clone()),
                reason: reason.clone(),
            }]);
            assert_eq!(migration.retrying(), Some(&MigrationError::Delete(reason)));
            assert_eq!(migration.failure(), None);
            assert!(!migration.sent_deletes.contains("page-1"));

            assert_eq!(
                block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 102)),
                Ok(0)
            );
            assert_eq!(calls(&recorder), (Vec::new(), vec![deleted.clone()]));
            block_on(migration.begin_switch(
                &mut source,
                &mut peer,
                &mut blobs,
                &mut NoReferences,
                103,
            ))
            .unwrap();
            assert_eq!(calls(&recorder), (Vec::new(), Vec::new()));

            let mut view = target(&first, &source);
            view.docs.remove(&deleted);
            assert_eq!(block_on(migration.try_commit(&mut source, &view)), Ok(None));
            migration.on_peer_events(&[PeerSyncEvent::Deleted {
                addresses: vec![deleted],
            }]);
            assert_eq!(migration.retrying(), None);
            assert!(
                block_on(migration.try_commit(&mut source, &view))
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn terminal_delete_and_permission_failures_stop_all_writes_until_cancel() {
        let deleted = page("cloud-1", "page-1");
        let delete_failures = [
            PeerFailureReason::QuotaExceeded,
            PeerFailureReason::ReadOnly,
            PeerFailureReason::Protocol,
        ]
        .into_iter()
        .map(|reason| {
            (
                PeerSyncEvent::RequestFailed {
                    operation: PeerOperation::Delete,
                    address: Some(deleted.clone()),
                    reason: reason.clone(),
                },
                MigrationError::Delete(reason),
            )
        });
        let permission_failure = (
            PeerSyncEvent::PermissionRevoked {
                address: Some(deleted.clone()),
            },
            MigrationError::Account(RemoteError::PermissionRevoked),
        );
        for (event, failure) in delete_failures.chain([permission_failure]) {
            let mut source = source();
            let mut catalog = MemoryCatalog::default();
            let recorder = RecordingPeer::default();
            let mut peer = recorder.handle();
            let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
            block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
            block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
            block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
            let first = pushes(&recorder);
            migration.on_peer_events(&committed(&first));
            source.docs.remove("page-1");
            block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 2)).unwrap();
            assert_eq!(calls(&recorder), (Vec::new(), vec![deleted.clone()]));

            migration.on_peer_events(&[event]);
            assert_eq!(migration.failure(), Some(&failure));
            assert_eq!(migration.retrying(), None);
            assert!(migration.sent_deletes.contains("page-1"));

            let saved = serde_json::to_vec(&migration.snapshot()).unwrap();
            let snapshot = serde_json::from_slice(&saved).unwrap();
            let resumed = EnableCloud::resume(snapshot, &source).unwrap();
            source.write("page-2", b"new page");
            let expected = match &failure {
                MigrationError::Account(err) => ClientError::Remote(err.clone()),
                failure => ClientError::Store(format!(
                    "workspace upload stopped after a failure: {failure:?}"
                )),
            };
            for (mut migration, recorder) in
                [(migration, recorder), (resumed, RecordingPeer::default())]
            {
                assert_eq!(migration.failure(), Some(&failure));
                let mut peer = recorder.handle();
                let mut blobs = MemoryBlobs::default();
                assert_eq!(
                    block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 3)).as_ref(),
                    Err(&expected)
                );
                assert_eq!(
                    block_on(migration.upload_blobs(&mut source, &mut blobs)).as_ref(),
                    Err(&expected)
                );
                assert_eq!(
                    block_on(migration.begin_switch(
                        &mut source,
                        &mut peer,
                        &mut blobs,
                        &mut NoReferences,
                        4,
                    ))
                    .as_ref(),
                    Err(&expected)
                );
                assert_eq!(calls(&recorder), (Vec::new(), Vec::new()));
                assert!(blobs.stored.is_empty());
                assert!(!source.fenced);
                assert_eq!(migration.phase(), &EnableCloudPhase::CatchingUp);

                let local_docs = source.docs.clone();
                assert_eq!(
                    block_on(migration.cancel(&mut source)),
                    Ok(Some("cloud-1".into()))
                );
                assert_eq!(migration.phase(), &EnableCloudPhase::Local);
                assert_eq!(migration.failure(), None);
                assert_eq!(migration.pending_deletes(), 0);
                assert!(!source.fenced);
                assert_eq!(source.docs, local_docs);
            }
        }
    }

    #[test]
    fn a_delete_receipt_settles_only_earlier_pushes_for_that_page() {
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        let deleted = page("cloud-1", "page-1");
        migration
            .address_keys
            .insert(deleted.clone(), "page-1".into());
        migration.pending_deletes.insert("page-1".into(), 2);
        migration.sent_deletes.insert("page-1".into());
        migration.unconfirmed = [
            ("page-1".into(), 1),
            ("page-1".into(), 2),
            ("page-1".into(), 3),
            ("page-2".into(), 1),
        ]
        .into();

        migration.on_peer_events(&[PeerSyncEvent::Deleted {
            addresses: vec![deleted],
        }]);
        assert_eq!(
            migration.unconfirmed,
            [("page-1".into(), 3), ("page-2".into(), 1)].into()
        );
    }

    #[test]
    fn the_switch_waits_for_content_proof_of_pure_deletions_in_the_root_and_a_live_page() {
        use y_octo::{Any, DocOptions};

        for kind in ["map", "text", "array"] {
            for key in ["local-ws", "page-1"] {
                let mut source = source();
                let mut catalog = MemoryCatalog::default();
                let recorder = RecordingPeer::default();
                let mut peer = recorder.handle();
                let mut blobs = MemoryBlobs::default();
                let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");

                let mut local = DocOptions::from_identity(55, "local".into()).build();
                if key == "local-ws" {
                    local
                        .apply_update_from_binary_v1(&source.docs[key].update_v1)
                        .unwrap();
                }
                match kind {
                    "map" => local
                        .get_or_create_map("meta")
                        .unwrap()
                        .insert("name".into(), Any::String("Before".into()))
                        .unwrap(),
                    "text" => local
                        .get_or_create_text("plain")
                        .unwrap()
                        .insert(0, "Before")
                        .unwrap(),
                    "array" => local
                        .get_or_create_array("items")
                        .unwrap()
                        .insert(0, Any::String("Before".into()))
                        .unwrap(),
                    _ => unreachable!(),
                }
                let before = local.encode_update_v1().unwrap();
                source.docs.remove(key);
                source.write(key, &before);
                block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
                block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
                block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
                let first = pushes(&recorder);
                migration.on_peer_events(&committed(&first));

                let clocks = local.get_state_vector();
                match kind {
                    "map" => local.get_or_create_map("meta").unwrap().remove("name"),
                    "text" => local
                        .get_or_create_text("plain")
                        .unwrap()
                        .remove(0, 6)
                        .unwrap(),
                    "array" => local
                        .get_or_create_array("items")
                        .unwrap()
                        .remove(0, 1)
                        .unwrap(),
                    _ => unreachable!(),
                }
                assert_eq!(local.get_state_vector(), clocks, "{kind} in {key}");
                let after = local.encode_update_v1().unwrap();
                let doc = source.docs.get_mut(key).unwrap();
                doc.update_v1 = after.clone();
                doc.version += 1;
                block_on(migration.begin_switch(
                    &mut source,
                    &mut peer,
                    &mut blobs,
                    &mut NoReferences,
                    2,
                ))
                .unwrap();
                migration.on_peer_events(&committed(&pushes(&recorder)));

                let addr = page("cloud-1", "page-1");
                let mut view = target(&first, &source);
                view.root_update_v1 = catalog.roots["cloud-1"].clone();
                if key == "local-ws" {
                    assert_eq!(
                        block_on(migration.try_commit(&mut source, &view)),
                        Ok(None),
                        "{kind} in {key}"
                    );
                    let mut remote = DocOptions::from_identity(88, "target".into()).build();
                    remote
                        .apply_update_from_binary_v1(&view.root_update_v1)
                        .unwrap();
                    remote.apply_update_from_binary_v1(&after).unwrap();
                    view.root_update_v1 = remote.encode_update_v1().unwrap();
                } else {
                    // The read-back before the delete and a read-back without the page both
                    // hold the switch. Only the page after the delete proves it.
                    for (read_back, arm) in [(Some(before), "stale"), (None, "missing")] {
                        match read_back {
                            Some(update) => view.doc_updates_v1.insert(addr.clone(), update),
                            None => view.doc_updates_v1.remove(&addr),
                        };
                        assert_eq!(
                            block_on(migration.try_commit(&mut source, &view)),
                            Ok(None),
                            "{kind} in {key}, {arm} read-back"
                        );
                    }
                    view.doc_updates_v1.insert(addr, after);
                }
                assert!(
                    block_on(migration.try_commit(&mut source, &view))
                        .unwrap()
                        .is_some(),
                    "{kind} in {key}"
                );
            }
        }
    }

    #[test]
    fn a_page_proof_holds_until_a_local_edit_or_a_restart_and_a_cancel_reopens_writes() {
        let mut source = source();
        let mut catalog = MemoryCatalog::default();
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut blobs = MemoryBlobs::default();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
        let first = pushes(&recorder);
        migration.on_peer_events(&committed(&first));
        block_on(migration.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 2))
            .unwrap();

        // A read-back with a foreign root proves the pages but holds the switch.
        let full = target(&first, &source);
        let foreign_root = TargetView {
            root_update_v1: root_of("other", 99),
            ..full.clone()
        };
        assert_eq!(
            block_on(migration.try_commit(&mut source, &foreign_root)),
            Ok(None)
        );
        let saved = serde_json::to_string(&migration.snapshot()).unwrap();

        // A local edit voids the proof of that page only.
        block_on(migration.release_switch(&mut source)).unwrap();
        edit(&mut source, "page-1", "+edit", 8);
        block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 3)).unwrap();
        migration.on_peer_events(&committed(&pushes(&recorder)));
        block_on(migration.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 4))
            .unwrap();
        let without_pages = TargetView {
            doc_updates_v1: BTreeMap::new(),
            ..target(&first, &source)
        };
        assert_eq!(
            block_on(migration.try_commit(&mut source, &without_pages)),
            Ok(None)
        );
        let addr = page("cloud-1", "page-1");
        let mut edited_page = without_pages.clone();
        edited_page
            .doc_updates_v1
            .insert(addr.clone(), source.docs["page-1"].update_v1.clone());
        assert!(
            block_on(migration.try_commit(&mut source, &edited_page))
                .unwrap()
                .is_some()
        );

        // A restarted move proves every page again, and a cancel reopens local writes.
        let mut source = self::source();
        let mut resumed =
            EnableCloud::resume(serde_json::from_str(&saved).unwrap(), &source).unwrap();
        let new_peer = RecordingPeer::default();
        let mut peer = new_peer.handle();
        block_on(resumed.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 5))
            .unwrap();
        assert_eq!(calls(&new_peer), (Vec::new(), Vec::new()));
        let without_pages = TargetView {
            doc_updates_v1: BTreeMap::new(),
            ..full
        };
        assert_eq!(
            block_on(resumed.try_commit(&mut source, &without_pages)),
            Ok(None)
        );
        assert!(source.fenced);
        assert_eq!(
            block_on(resumed.cancel(&mut source)),
            Ok(Some("cloud-1".into()))
        );
        assert!(!source.fenced);
        edit(&mut source, "page-1", "+after cancel", 9);
        assert_eq!(source.docs["page-1"].version, 2);
    }

    #[test]
    fn page_proofs_add_up_in_any_order_and_a_stale_read_back_or_a_missing_page_voids_one() {
        for arm in [
            "one page per call, in reverse order",
            "stale read-back",
            "page that leaves the target",
        ] {
            let mut source = source();
            let mut catalog = MemoryCatalog::default();
            let recorder = RecordingPeer::default();
            let mut peer = recorder.handle();
            let mut blobs = MemoryBlobs::default();
            let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
            block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
            block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
            block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
            let first = pushes(&recorder);
            migration.on_peer_events(&committed(&first));
            block_on(migration.begin_switch(
                &mut source,
                &mut peer,
                &mut blobs,
                &mut NoReferences,
                2,
            ))
            .unwrap();
            let full = target(&first, &source);
            let foreign_root = TargetView {
                root_update_v1: root_of("other", 99),
                ..full.clone()
            };
            if arm == "page that leaves the target" {
                // Every page is proved while a foreign root holds the switch.
                assert_eq!(
                    block_on(migration.try_commit(&mut source, &foreign_root)),
                    Ok(None)
                );
                assert_eq!(migration.verified_docs.len(), 3);
                let addr = page("cloud-1", "page-1");
                // A read-back of a page that the target does not list proves nothing.
                let mut gone = full.clone();
                gone.docs.remove(&addr);
                assert_eq!(block_on(migration.try_commit(&mut source, &gone)), Ok(None));
                assert_eq!(migration.verified_docs.len(), 2);
                assert!(!migration.verified_docs.contains_key("page-1"));
                // Back in the target: without a read-back or with a stale one, it waits.
                let mut back = full.clone();
                back.doc_updates_v1.remove(&addr);
                let mut stale = full.clone();
                stale
                    .doc_updates_v1
                    .insert(addr.clone(), doc_of("old snapshot", 91));
                for view in [&back, &stale] {
                    assert_eq!(block_on(migration.try_commit(&mut source, view)), Ok(None));
                }
                // A full read-back of that page alone proves it. The other pages keep their
                // proofs without a read-back.
                let mut only_page_1 = back.clone();
                only_page_1.doc_updates_v1 =
                    BTreeMap::from([(addr.clone(), full.doc_updates_v1[&addr].clone())]);
                assert!(
                    block_on(migration.try_commit(&mut source, &only_page_1))
                        .unwrap()
                        .is_some(),
                    "{arm}"
                );
                continue;
            }
            if arm == "stale read-back" {
                // Every page is proved while a foreign root holds the switch.
                assert_eq!(
                    block_on(migration.try_commit(&mut source, &foreign_root)),
                    Ok(None)
                );
                // A read-back whose check fails with an error also voids the proof.
                let good = source.docs["page-1"].update_v1.clone();
                source.docs.get_mut("page-1").unwrap().update_v1 = b"garbage".to_vec();
                assert!(block_on(migration.try_commit(&mut source, &full)).is_err());
                source.docs.get_mut("page-1").unwrap().update_v1 = good;
                assert!(!migration.verified_docs.contains_key("page-1"));
                let mut others = full.clone();
                others.doc_updates_v1.remove(&page("cloud-1", "page-1"));
                assert_eq!(
                    block_on(migration.try_commit(&mut source, &others)),
                    Ok(None)
                );
                assert_eq!(
                    block_on(migration.try_commit(&mut source, &foreign_root)),
                    Ok(None)
                );
                let mut stale = full.clone();
                stale
                    .doc_updates_v1
                    .insert(page("cloud-1", "page-1"), doc_of("old snapshot", 91));
                assert_eq!(
                    block_on(migration.try_commit(&mut source, &stale)),
                    Ok(None)
                );
                let without_pages = TargetView {
                    doc_updates_v1: BTreeMap::new(),
                    ..full.clone()
                };
                assert_eq!(
                    block_on(migration.try_commit(&mut source, &without_pages)),
                    Ok(None),
                    "{arm}"
                );
                assert!(
                    block_on(migration.try_commit(&mut source, &full))
                        .unwrap()
                        .is_some(),
                    "{arm}"
                );
                continue;
            }
            let mut pages: Vec<_> = full.doc_updates_v1.iter().collect();
            pages.reverse();
            let last = pages.len() - 1;
            for (proved, (address, update)) in pages.into_iter().enumerate() {
                let view = TargetView {
                    doc_updates_v1: BTreeMap::from([(address.clone(), update.clone())]),
                    ..full.clone()
                };
                let commit = block_on(migration.try_commit(&mut source, &view)).unwrap();
                assert_eq!(migration.verified_docs.len(), proved + 1, "{arm}");
                assert_eq!(commit.is_some(), proved == last, "{arm}");
            }
        }
    }

    #[test]
    fn a_failed_read_back_of_an_earlier_page_still_voids_the_proofs_that_it_contradicts() {
        for arm in ["page that leaves the target", "stale read-back"] {
            let mut source = source();
            source.write("page-2", &doc_of("page-2", 7));
            let mut catalog = MemoryCatalog::default();
            let recorder = RecordingPeer::default();
            let mut peer = recorder.handle();
            let mut blobs = MemoryBlobs::default();
            let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
            block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
            block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
            block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
            let first = pushes(&recorder);
            migration.on_peer_events(&committed(&first));
            block_on(migration.begin_switch(
                &mut source,
                &mut peer,
                &mut blobs,
                &mut NoReferences,
                2,
            ))
            .unwrap();
            let full = target(&first, &source);
            // Every page is proved while a foreign root holds the switch.
            let foreign_root = TargetView {
                root_update_v1: root_of("other", 99),
                ..full.clone()
            };
            assert_eq!(
                block_on(migration.try_commit(&mut source, &foreign_root)),
                Ok(None)
            );
            assert!(migration.verified_docs.contains_key("page-1"), "{arm}");
            assert!(migration.verified_docs.contains_key("page-2"), "{arm}");

            // The check of `db$folders` fails before `page-1` comes up. The same read-back
            // drops `page-1` or carries a stale body of it.
            let addr = page("cloud-1", "page-1");
            let mut broken = full.clone();
            if arm == "page that leaves the target" {
                broken.docs.remove(&addr);
                broken.doc_updates_v1.remove(&addr);
            } else {
                broken
                    .doc_updates_v1
                    .insert(addr.clone(), doc_of("old snapshot", 91));
            }
            broken.doc_updates_v1.remove(&page("cloud-1", "page-2"));
            let good = source.docs["db$folders"].update_v1.clone();
            source.docs.get_mut("db$folders").unwrap().update_v1 = b"garbage".to_vec();
            assert!(
                block_on(migration.try_commit(&mut source, &broken)).is_err(),
                "{arm}"
            );
            source.docs.get_mut("db$folders").unwrap().update_v1 = good;
            assert!(!migration.verified_docs.contains_key("page-1"), "{arm}");
            assert!(!migration.verified_docs.contains_key("db$folders"), "{arm}");
            assert!(migration.verified_docs.contains_key("page-2"), "{arm}");

            // The target lists `page-1` again without its body: the switch waits for it.
            let mut listed = full.clone();
            listed.doc_updates_v1.remove(&addr);
            assert_eq!(
                block_on(migration.try_commit(&mut source, &listed)),
                Ok(None),
                "{arm}"
            );
            assert!(
                block_on(migration.try_commit(&mut source, &full))
                    .unwrap()
                    .is_some(),
                "{arm}"
            );
        }
    }

    #[test]
    fn a_retried_push_never_blocks_the_switch_once_its_receipt_arrives() {
        let mut source = source();
        let mut catalog = MemoryCatalog::default();
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut blobs = MemoryBlobs::default();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
        block_on(migration.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 2))
            .unwrap();
        let sent = pushes(&recorder);
        migration.on_peer_events(&[PeerSyncEvent::RequestFailed {
            operation: affine_store::PeerOperation::Push,
            address: Some(sent[0].0.clone()),
            reason: PeerFailureReason::RateLimited {
                retry_after_ms: Some(100),
            },
        }]);
        assert!(migration.retrying().is_some());
        assert_eq!(migration.failure(), None);
        let view = target(&sent, &source);
        assert_eq!(block_on(migration.try_commit(&mut source, &view)), Ok(None));

        // The peer sent the push again and every receipt arrived.
        migration.on_peer_events(&committed(&sent));
        assert_eq!(migration.retrying(), None);
        assert!(
            block_on(migration.try_commit(&mut source, &view))
                .unwrap()
                .is_some()
        );
        assert!(source.fenced);
        block_on(migration.release_after_commit(&mut source)).unwrap();
        assert!(!source.fenced);
    }

    #[test]
    fn a_failure_or_cancel_before_the_switch_keeps_the_local_workspace() {
        let mut source = source();
        let before = source.docs.clone();
        let mut catalog = MemoryCatalog::default();
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut blobs = MemoryBlobs::default();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();

        // A failed blob upload during the switch releases the fence.
        blobs.errors.push_back(RemoteError::QuotaExceeded);
        let switch = block_on(migration.begin_switch(
            &mut source,
            &mut peer,
            &mut blobs,
            &mut NoReferences,
            2,
        ));
        assert_eq!(switch, Err(ClientError::Remote(RemoteError::QuotaExceeded)));
        assert!(!source.fenced);
        assert_eq!(migration.phase(), &EnableCloudPhase::CatchingUp);

        block_on(migration.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 3))
            .unwrap();
        let sent = pushes(&recorder);
        migration.on_peer_events(&committed(&sent));
        migration.on_peer_events(&[PeerSyncEvent::PermissionRevoked { address: None }]);
        let view = target(&sent, &source);
        assert_eq!(block_on(migration.try_commit(&mut source, &view)), Ok(None));
        assert_eq!(
            migration.failure(),
            Some(&MigrationError::Account(RemoteError::PermissionRevoked))
        );

        assert_eq!(
            block_on(migration.cancel(&mut source)),
            Ok(Some("cloud-1".to_string()))
        );
        assert_eq!(migration.phase(), &EnableCloudPhase::Local);
        assert!(migration.skipped_keys().is_empty());
        assert!(!source.fenced);
        assert_eq!(source.docs, before);
        // A new move after the cancel starts with a new seed.
        let snapshot = migration.snapshot();
        assert_eq!(snapshot.seed_root_v1, None);
    }
}
