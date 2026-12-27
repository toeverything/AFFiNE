//! The durable state of a move, kept across a process restart.

use std::collections::{BTreeMap, BTreeSet};

use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, Serialize};

use super::{CloudCopySource, EnableCloud, EnableCloudPhase, MigrationError, target_address};
use crate::{ClientError, ClientResult};

/// Everything a restarted process needs to continue the same move with the same cloud
/// workspace. A terminal failure still blocks the move after a restart. Transient failures
/// can go again with the new peer.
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
    /// The last push sequence that each pending delete replaces.
    #[serde(default)]
    pub pending_delete_bounds: BTreeMap<String, u64>,
    pub uploaded_blobs: BTreeSet<String>,
    pub skipped_keys: BTreeSet<String>,
    /// A failure that stops the move until a cancel.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "snapshot_failure"
    )]
    pub failure: Option<MigrationError>,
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
            pending_deletes: self.pending_deletes.keys().cloned().collect(),
            pending_delete_bounds: self.pending_deletes.clone(),
            uploaded_blobs: self.uploaded_blobs.clone(),
            skipped_keys: self.skipped_keys.clone(),
            failure: self.failure.clone(),
        }
    }

    /// Continue a move after a restart with a new peer. A move that was switching continues
    /// from `CatchingUp`: the write fence ended with the old process, so the switch starts
    /// again. Pushes and deletes without a receipt died with the old peer, so their documents
    /// count as not copied and their deletes as not sent; the next copy sends them again with
    /// new sequence numbers. A prepared create request is never sent again: confirm first.
    /// Page proofs stay behind: a page can change while no fence holds it, so the next switch
    /// reads back every live page again.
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
            // An older host could store this phase after a create with an unknown result.
            EnableCloudPhase::Preparing
                if snapshot.seed_root_v1.is_some() && snapshot.remote_workspace_id.is_none() =>
            {
                EnableCloudPhase::PendingConfirmation
            }
            phase => phase,
        };
        // A copy without a receipt may not have arrived: the next copy sends it again, and a
        // local delete still reaches the target.
        let pending_deletes: BTreeMap<String, u64> = snapshot
            .pending_deletes
            .into_iter()
            .map(|key| {
                let bound = snapshot
                    .pending_delete_bounds
                    .get(&key)
                    .or_else(|| snapshot.last_seq.get(&key))
                    .copied()
                    .unwrap_or_default();
                (key, bound)
            })
            .collect();
        let mut copied = snapshot.copied;
        for (key, seq) in &snapshot.unconfirmed {
            if pending_deletes.get(key).is_none_or(|bound| seq > bound) {
                copied.insert(key.clone(), None);
            }
        }
        let address_keys = match &snapshot.remote_workspace_id {
            Some(remote) => snapshot
                .last_seq
                .keys()
                .chain(pending_deletes.keys())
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
            pending_deletes,
            sent_deletes: BTreeSet::new(),
            uploaded_blobs: snapshot.uploaded_blobs,
            skipped_keys: snapshot.skipped_keys,
            verified_docs: BTreeMap::new(),
            failure: snapshot.failure,
            retrying: None,
        })
    }
}

mod snapshot_failure {
    use affine_store::PeerFailureReason;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::{enable_cloud::MigrationError, remote::RemoteError};

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "MigrationError", rename_all = "camelCase")]
    enum Failure {
        Push(String),
        Delete(#[serde(with = "PeerReason")] PeerFailureReason),
        Blob(String),
        Account(#[serde(with = "AccountError")] RemoteError),
    }

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "PeerFailureReason", rename_all = "camelCase")]
    enum PeerReason {
        TransientNetwork,
        RateLimited { retry_after_ms: Option<u64> },
        QuotaExceeded,
        ReadOnly,
        Protocol,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "RemoteError", rename_all = "camelCase")]
    enum AccountError {
        TransientNetwork,
        RateLimited { retry_after_ms: Option<u64> },
        SessionExpired,
        PermissionRevoked,
        ReadOnly,
        QuotaExceeded,
        SeatLimitExceeded,
        OwnerCannotLeave,
        OwnsTeamWorkspace,
        InvalidOrExpiredInvite,
        InviteAccountMismatch,
        AlreadyMember,
        AccountDeleted,
        UnsupportedServerVersion,
        Protocol(String),
    }

    pub(super) fn serialize<S: Serializer>(
        failure: &Option<MigrationError>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(transparent)]
        struct BorrowedFailure<'a>(#[serde(with = "Failure")] &'a MigrationError);

        failure.as_ref().map(BorrowedFailure).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<MigrationError>, D::Error> {
        #[derive(Deserialize)]
        #[serde(transparent)]
        struct OwnedFailure(#[serde(with = "Failure")] MigrationError);

        Option::<OwnedFailure>::deserialize(deserializer)
            .map(|value| value.map(|failure| failure.0))
    }
}

#[cfg(test)]
mod tests {
    use affine_store::PeerFailureReason;

    use super::*;
    use crate::{remote::RemoteError, test_ports::scope};

    #[test]
    fn a_snapshot_preserves_each_failure_and_loads_without_one() {
        let mut migration = EnableCloud::new(scope("alice"), "local-ws", "Notes");
        let accounts = [
            RemoteError::TransientNetwork,
            RemoteError::RateLimited {
                retry_after_ms: None,
            },
            RemoteError::RateLimited {
                retry_after_ms: Some(50),
            },
            RemoteError::SessionExpired,
            RemoteError::PermissionRevoked,
            RemoteError::ReadOnly,
            RemoteError::QuotaExceeded,
            RemoteError::SeatLimitExceeded,
            RemoteError::OwnerCannotLeave,
            RemoteError::OwnsTeamWorkspace,
            RemoteError::InvalidOrExpiredInvite,
            RemoteError::InviteAccountMismatch,
            RemoteError::AlreadyMember,
            RemoteError::AccountDeleted,
            RemoteError::UnsupportedServerVersion,
            RemoteError::Protocol("invalid response".into()),
        ];
        let deletes = [
            PeerFailureReason::TransientNetwork,
            PeerFailureReason::RateLimited {
                retry_after_ms: None,
            },
            PeerFailureReason::RateLimited {
                retry_after_ms: Some(50),
            },
            PeerFailureReason::QuotaExceeded,
            PeerFailureReason::ReadOnly,
            PeerFailureReason::Protocol,
        ];
        let failures = accounts
            .into_iter()
            .map(MigrationError::Account)
            .chain(deletes.into_iter().map(MigrationError::Delete))
            .chain([
                MigrationError::Push("push error".into()),
                MigrationError::Blob("blob key".into()),
            ]);
        for failure in std::iter::once(None).chain(failures.map(Some)) {
            migration.failure = failure;
            let expected = migration.snapshot();
            let json = serde_json::to_value(&expected).unwrap();
            assert_eq!(json.get("failure").is_some(), expected.failure.is_some());
            assert_eq!(
                serde_json::from_value::<EnableCloudSnapshot>(json).unwrap(),
                expected
            );
        }
    }
}
