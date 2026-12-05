#![forbid(unsafe_code)]

pub mod address;
pub mod blob;
pub mod clock;
pub mod directory;
pub mod error;
pub mod id_converter;
pub mod idb;
pub mod peer;
pub mod share_ingest;
mod space_type;
#[cfg(not(target_family = "wasm"))]
pub mod sqlite;
pub mod workspace_db;

pub use address::{
    AccountScope, CanonicalOrigin, CommitReceipt, DocAddress, DocRoute, LocalSeq, SpaceKind,
    UserspaceResource, WorkspaceResource, WorkspaceTableKind,
};
pub use clock::{Clock, ManualClock};
pub use error::{StoreError, StoreResult};
pub use id_converter::IdConverter;
pub use peer::{
    DocDiff, PeerFailureReason, PeerOperation, PeerSyncEvent, PeerSyncState, PushIntent,
};
pub use space_type::SpaceType;

/// The user ID for an unsigned local workspace.
pub const LOCAL_USER_ID: &str = "__local__";
