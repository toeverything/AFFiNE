use std::collections::BTreeMap;

use crate::{CommitReceipt, DocAddress};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeerSyncState {
    Offline,
    Connecting,
    Ready,
    ReconnectScheduled { next_attempt_at_ms: i64 },
    AuthRequired,
    PermissionRevoked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushIntent {
    Create,
    Update,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeerOperation {
    Connect,
    Load,
    Subscribe,
    InspectInventory,
    Push,
    Delete,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerFailureReason {
    TransientNetwork,
    RateLimited { retry_after_ms: Option<u64> },
    QuotaExceeded,
    ReadOnly,
    Protocol,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocDiff {
    pub state_vector_v1: Vec<u8>,
    pub update_v1: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerSyncEvent {
    Ready,
    Subscribed {
        addresses: Vec<DocAddress>,
    },
    Unsubscribed {
        addresses: Vec<DocAddress>,
    },
    Loaded {
        address: DocAddress,
        diff: DocDiff,
        timestamp_ms: i64,
    },
    Missing {
        address: DocAddress,
    },
    Committed {
        receipt: CommitReceipt,
        timestamp_ms: i64,
    },
    Inventory {
        timestamps: BTreeMap<DocAddress, i64>,
    },
    Deleted {
        addresses: Vec<DocAddress>,
    },
    Updated {
        address: DocAddress,
        updates_v1: Vec<Vec<u8>>,
        timestamp_ms: i64,
    },
    Invalidated {
        inventory_changed: bool,
    },
    AwarenessRequested {
        address: DocAddress,
    },
    Awareness {
        address: DocAddress,
        update_v1: Vec<u8>,
    },
    AuthRequired {
        address: Option<DocAddress>,
    },
    PermissionRevoked {
        address: Option<DocAddress>,
    },
    RequestFailed {
        operation: PeerOperation,
        address: Option<DocAddress>,
        reason: PeerFailureReason,
    },
    Disconnected,
}
