//! The durable state of a move, kept across a process restart.

use std::collections::{BTreeMap, BTreeSet};

use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, Serialize};

use super::{CloudCopySource, EnableCloud, EnableCloudPhase, target_address};
use crate::{ClientError, ClientResult};

/// Everything a restarted process needs to continue the same move with the same cloud
/// workspace. Failures are left out: the restarted peer reports them again.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnableCloudSnapshot {
    pub phase: EnableCloudPhase,
    pub origin: String,
    pub user_id: String,
    pub local_workspace_id: String,
    pub name: String,
    pub seed_root_v1: Option<Vec<u8>>,
    pub known_workspaces: BTreeSet<String>,
    pub candidates: BTreeSet<String>,
    pub remote_workspace_id: Option<String>,
    pub last_seq: BTreeMap<String, u64>,
    /// `None` marks a copy without a receipt from the old peer.
    pub copied: BTreeMap<String, Option<u64>>,
    /// Source key and sequence number of each push without a receipt.
    pub unconfirmed: BTreeSet<(String, u64)>,
    /// Source keys of copied documents whose delete the target has not confirmed.
    pub pending_deletes: BTreeSet<String>,
    pub uploaded_blobs: BTreeSet<String>,
    pub skipped_keys: BTreeSet<String>,
}

impl EnableCloud {
    pub fn snapshot(&self) -> EnableCloudSnapshot {
        EnableCloudSnapshot {
            phase: self.phase.clone(),
            origin: self.scope.origin.to_string(),
            user_id: self.scope.user_id.clone(),
            local_workspace_id: self.local_workspace_id.clone(),
            name: self.name.clone(),
            seed_root_v1: self.seed_root_v1.clone(),
            known_workspaces: self.known_workspaces.clone(),
            candidates: self.candidates.clone(),
            remote_workspace_id: self.remote_workspace_id.clone(),
            last_seq: self.last_seq.clone(),
            copied: self.copied.clone(),
            unconfirmed: self.unconfirmed.clone(),
            pending_deletes: self.pending_deletes.clone(),
            uploaded_blobs: self.uploaded_blobs.clone(),
            skipped_keys: self.skipped_keys.clone(),
        }
    }

    /// Continue a move after a restart with a new peer. A move that was switching continues
    /// from `CatchingUp`: the write fence ended with the old process, so the switch starts
    /// again. Pushes and deletes without a receipt died with the old peer, so their documents
    /// count as not copied and their deletes as not sent; the next copy sends them again with
    /// new sequence numbers. A prepared create request is never sent again: confirm first.
    pub fn resume(
        snapshot: EnableCloudSnapshot,
        source: &dyn CloudCopySource,
    ) -> ClientResult<Self> {
        if snapshot.local_workspace_id != source.local_workspace_id() {
            return Err(ClientError::Store(
                "the snapshot belongs to another local workspace".into(),
            ));
        }
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(&snapshot.origin)?,
            user_id: snapshot.user_id,
        };
        let phase = match snapshot.phase {
            EnableCloudPhase::Switching => EnableCloudPhase::CatchingUp,
            phase => phase,
        };
        // A copy without a receipt may not have arrived: the next copy sends it again, and a
        // local delete still reaches the target.
        let mut copied = snapshot.copied;
        for (key, _) in &snapshot.unconfirmed {
            copied.insert(key.clone(), None);
        }
        let address_keys = match &snapshot.remote_workspace_id {
            Some(remote) => snapshot
                .last_seq
                .keys()
                .chain(&snapshot.pending_deletes)
                .filter_map(|key| {
                    target_address(key, &snapshot.local_workspace_id, &scope, remote)
                        .map(|address| (address, key.clone()))
                })
                .collect(),
            None => BTreeMap::new(),
        };
        Ok(Self {
            phase,
            scope,
            local_workspace_id: snapshot.local_workspace_id,
            name: snapshot.name,
            seed_root_v1: snapshot.seed_root_v1,
            create_armed: false,
            known_workspaces: snapshot.known_workspaces,
            candidates: snapshot.candidates,
            remote_workspace_id: snapshot.remote_workspace_id,
            last_seq: snapshot.last_seq,
            copied,
            unconfirmed: BTreeSet::new(),
            address_keys,
            pending_deletes: snapshot.pending_deletes,
            sent_deletes: BTreeSet::new(),
            uploaded_blobs: snapshot.uploaded_blobs,
            skipped_keys: snapshot.skipped_keys,
            failure: None,
            retrying: None,
        })
    }
}
