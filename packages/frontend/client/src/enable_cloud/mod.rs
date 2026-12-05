//! A resumable move of a local workspace into a new cloud workspace.
//!
//! `Local -> Preparing -> Copying -> CatchingUp -> Switching -> Cloud`
//!
//! - `Preparing` records the workspaces that the account already has, then creates the cloud
//!   workspace with the local root as its initial state. When the result of the create request
//!   is unknown, the move stops in `PendingConfirmation`. Each new writable workspace is a
//!   candidate until its root proves or disproves that it holds that seed. The move creates
//!   again only after it disproves every candidate.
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
    AccountScope, DocAddress, LocalSeq, PeerFailureReason, PeerSyncEvent, PushIntent,
};
use serde::{Deserialize, Serialize};

pub use plan::{
    CloudCopySource, NoReferences, ReferenceRewriter, SourceBlob, SourceDoc, SourceFuture,
    target_address,
};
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
    /// No new writable workspace exists. A new create is safe.
    NotCreated,
    /// New writable workspaces exist. Read the root of each one and pass it to
    /// [`EnableCloud::verify_candidate_root`]. No create is possible until they are settled.
    UnverifiedCandidates(Vec<String>),
}

/// What the cloud workspace holds, read back before the switch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TargetView {
    /// Every document of the cloud workspace.
    pub docs: BTreeSet<DocAddress>,
    /// The current cloud root.
    pub root_update_v1: Vec<u8>,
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
    /// The prepared create request may go out. A restarted process never sends it again
    /// before a confirmation.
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
    /// Copied documents that the local workspace deleted since, by source key, until the
    /// target confirms the delete.
    pending_deletes: BTreeSet<String>,
    /// The deletes that went to the current peer.
    sent_deletes: BTreeSet<String>,
    uploaded_blobs: BTreeSet<String>,
    skipped_keys: BTreeSet<String>,
    /// A failure that stops the move until a cancel.
    failure: Option<MigrationError>,
    /// A failure that the peer retries. A later receipt clears it.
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
            pending_deletes: BTreeSet::new(),
            sent_deletes: BTreeSet::new(),
            uploaded_blobs: BTreeSet::new(),
            skipped_keys: BTreeSet::new(),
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

    /// A failure that the peer retries. It never blocks the switch.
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
        self.require(&[
            EnableCloudPhase::Copying,
            EnableCloudPhase::CatchingUp,
            EnableCloudPhase::Switching,
        ])?;
        let remote_id = self.remote_id()?;
        let mut versions = source.doc_versions().await?;
        // The root goes first so that the server knows the pages before their bodies arrive.
        versions.sort_by_key(|(key, _)| key != &self.local_workspace_id);
        let live: BTreeSet<String> = versions.iter().map(|(key, _)| key.clone()).collect();
        self.delete_removed(peer, &live, &remote_id, now_ms)?;
        let mut pushed = 0;
        for (key, version) in versions {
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
            self.pending_deletes.insert(key);
        }
        let unsent: Vec<String> = self
            .pending_deletes
            .difference(&self.sent_deletes)
            .cloned()
            .collect();
        for key in unsent {
            let Some(address) =
                target_address(&key, &self.local_workspace_id, &self.scope, remote_id)
            else {
                self.pending_deletes.remove(&key);
                continue;
            };
            peer.delete(address.clone(), now_ms)?;
            self.address_keys.insert(address, key.clone());
            self.sent_deletes.insert(key);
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
            if affine_store::blob::compute_blob_key(&blob.bytes) != key {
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
                    if self.unconfirmed.is_empty() {
                        self.retrying = None;
                    }
                }
                PeerSyncEvent::Deleted { addresses } => {
                    for address in addresses {
                        if let Some(key) = self.address_keys.get(address)
                            && self.pending_deletes.remove(key)
                        {
                            self.sent_deletes.remove(key);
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
                    address: Some(address),
                    reason,
                    ..
                } if self.address_keys.get(address).is_some_and(|key| {
                    self.unconfirmed.iter().any(|(pushed, _)| pushed == key)
                }) =>
                {
                    let err = MigrationError::Push(format!("{reason:?}"));
                    // The peer sends a push again after a network error or a rate limit.
                    match reason {
                        PeerFailureReason::TransientNetwork
                        | PeerFailureReason::RateLimited { .. } => self.retrying = Some(err),
                        PeerFailureReason::QuotaExceeded
                        | PeerFailureReason::ReadOnly
                        | PeerFailureReason::Protocol => self.failure = Some(err),
                    }
                }
                _ => {}
            }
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
    pub async fn try_commit(
        &mut self,
        source: &mut dyn CloudCopySource,
        target: &TargetView,
    ) -> ClientResult<Option<SwitchCommit>> {
        self.require(&[EnableCloudPhase::Switching])?;
        if self.failure.is_some()
            || !self.unconfirmed.is_empty()
            || !self.pending_deletes.is_empty()
        {
            return Ok(None);
        }
        let remote_id = self.remote_id()?;
        for (key, version) in source.doc_versions().await? {
            if self.skipped_keys.contains(&key) {
                continue;
            }
            if !self
                .copied
                .get(&key)
                .is_some_and(|copied| copied.is_some_and(|copied| copied >= version))
            {
                return Ok(None);
            }
            // The read-back must show every live document.
            if let Some(address) =
                target_address(&key, &self.local_workspace_id, &self.scope, &remote_id)
                && !target.docs.contains(&address)
            {
                return Ok(None);
            }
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
        // A local root without items has nothing to show.
        if matches!(
            check_root(&local_root, &target.root_update_v1),
            Ok(RootCheck::Foreign | RootCheck::PendingRoot)
        ) {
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
            source.write(key, key.as_bytes());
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

    /// The read-back of a target that holds every pushed document and the local root.
    fn target(pushed: &[(DocAddress, u64)], source: &MemorySource) -> TargetView {
        TargetView {
            docs: pushed.iter().map(|(address, _)| address.clone()).collect(),
            root_update_v1: source.docs["local-ws"].update_v1.clone(),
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
        source.write("page-1", b"+edit");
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
        let page_1 = expected.get_mut("page-1").unwrap();
        page_1.update_v1.extend_from_slice(b"+edit");
        page_1.version += 1;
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
    fn a_workspace_of_another_device_is_disproved_before_a_new_create() {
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

        // When every candidate is foreign, a new create is safe.
        let mut catalog = MemoryCatalog {
            create_results: vec![CreateOutcome::Fail(RemoteError::TransientNetwork)].into(),
            ..Default::default()
        };
        let mut source = source();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        assert!(block_on(migration.create_remote(&mut catalog, &mut source)).is_err());
        catalog.workspaces.push(workspace("other", false));
        block_on(migration.confirm_pending(&mut catalog)).unwrap();
        assert_eq!(
            migration.verify_candidate_root("other", &root_of("other", 99)),
            Ok(RootCheck::Foreign)
        );
        assert_eq!(migration.phase(), &EnableCloudPhase::Preparing);
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        assert_eq!(migration.remote_workspace_id(), Some("cloud-2"));

        // With no new workspace at all, a new create is safe at once.
        let mut catalog = MemoryCatalog {
            create_results: vec![CreateOutcome::Fail(RemoteError::TransientNetwork)].into(),
            ..Default::default()
        };
        let mut migration = EnableCloud::new(scope("bob"), "local-ws", "Notes");
        assert!(block_on(migration.create_remote(&mut catalog, &mut source)).is_err());
        assert_eq!(
            block_on(migration.confirm_pending(&mut catalog)),
            Ok(Confirmation::NotCreated)
        );
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        assert_eq!(catalog.creates, 2);
    }

    #[test]
    fn a_crash_after_the_create_request_confirms_instead_of_creating_again() {
        let mut catalog = MemoryCatalog::default();
        let mut source = source();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        let saved = block_on(migration.prepare_create(&mut catalog, &mut source)).unwrap();
        assert_eq!(saved.phase, EnableCloudPhase::PendingConfirmation);
        assert!(saved.seed_root_v1.is_some());
        // The server created the workspace, and the process ended before the answer.
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        drop(migration);

        let mut resumed = EnableCloud::resume(saved, &source).unwrap();
        assert!(block_on(resumed.create_remote(&mut catalog, &mut source)).is_err());
        assert_eq!(
            block_on(resumed.confirm_pending(&mut catalog)),
            Ok(Confirmation::UnverifiedCandidates(vec!["cloud-1".into()]))
        );
        let root = catalog.roots["cloud-1"].clone();
        assert_eq!(
            resumed.verify_candidate_root("cloud-1", &root),
            Ok(RootCheck::Matched)
        );
        assert_eq!(catalog.creates, 1);
    }

    #[test]
    fn a_restarted_process_sends_unconfirmed_copies_again_to_its_new_peer() {
        let mut source = source();
        let mut catalog = MemoryCatalog::default();
        let old_peer = RecordingPeer::default();
        let mut blobs = MemoryBlobs::default();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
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
        block_on(migration.create_remote(&mut catalog, &mut source)).unwrap();
        block_on(migration.copy(&mut source, &mut peer, &mut NoReferences, 1)).unwrap();
        let first = pushes(&recorder);
        migration.on_peer_events(&committed(&first));

        source.docs.remove("page-1");
        let snapshot = migration.snapshot();
        block_on(migration.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 2))
            .unwrap();
        let deleted = page("cloud-1", "page-1");
        assert_eq!(calls(&recorder), (Vec::new(), vec![deleted.clone()]));
        assert_eq!(migration.pending_deletes(), 1);
        let mut view = target(&first, &source);
        assert_eq!(block_on(migration.try_commit(&mut source, &view)), Ok(None));

        // A restart before the receipt sends the delete again to the new peer.
        let mut resumed = EnableCloud::resume(snapshot, &source).unwrap();
        let new_peer = RecordingPeer::default();
        block_on(resumed.copy(&mut source, &mut new_peer.handle(), &mut NoReferences, 3)).unwrap();
        assert_eq!(calls(&new_peer).1, vec![deleted.clone()]);

        migration.on_peer_events(&[PeerSyncEvent::Deleted {
            addresses: vec![deleted.clone()],
        }]);
        assert_eq!(migration.pending_deletes(), 0);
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
    fn a_retried_push_never_blocks_the_switch_once_its_receipt_arrives() {
        let mut source = source();
        let mut catalog = MemoryCatalog::default();
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut blobs = MemoryBlobs::default();
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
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
