pub mod blob;
pub mod doc;
mod import;
mod live_read;
pub mod migrations;
pub mod paths;
pub mod pushed_clock;
pub mod quarantine;
pub mod receipts;
pub mod scope;
pub mod session_mutations;
pub mod storage;
pub mod sync;

use std::collections::HashMap;

use chrono::{DateTime, NaiveDateTime};
use serde::{Deserialize, Serialize};

pub use doc::merge_updates;
pub use migrations::{FROZEN_SCHEMA_VERSION, MIGRATIONS, get_migrator};
pub use paths::{
    resolve_allowlisted_workspace_paths, resolve_workspace_db_path, sanitize_peer_name,
};
pub use pushed_clock::{CheckedAdvance, CommittedRow, PeerProof, SessionCommit, UpdateStamp};
pub use quarantine::{
    QuarantineCipher, QuarantineSummary, QuarantinedDocEntry, RestoreSummary, Sha256HmacCipher,
};
pub use receipts::{ContiguousSeqWatermark, PendingSeqSlot, ReceiptAdvanceOutcome};
pub use scope::{
    parse_scoped_peer_key, quarantine_peer_key, receipt_ledger_peer_key, resolve_account_scope,
    resolve_peer_key, scoped_peer_key,
};
pub use storage::{ChangedDocRead, SqliteDocStorage, SqliteImmediateWriteLock};

/// Convert Unix epoch milliseconds to a UTC `NaiveDateTime`.
pub fn millis_to_naive_utc(ms: i64) -> NaiveDateTime {
    DateTime::from_timestamp_millis(ms)
        .unwrap_or(DateTime::UNIX_EPOCH)
        .naive_utc()
}

/// Convert a UTC `NaiveDateTime` to Unix epoch milliseconds.
pub fn naive_utc_to_millis(ts: NaiveDateTime) -> i64 {
    ts.and_utc().timestamp_millis()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocUpdate {
    pub doc_id: String,
    pub timestamp: NaiveDateTime,
    pub bin: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocRecord {
    pub doc_id: String,
    pub bin: Vec<u8>,
    pub timestamp: NaiveDateTime,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocDiff {
    pub doc_id: String,
    pub missing: Vec<u8>,
    pub state: Vec<u8>,
    pub timestamp: NaiveDateTime,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocClock {
    pub doc_id: String,
    pub timestamp: NaiveDateTime,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetBlob {
    pub key: String,
    pub data: Vec<u8>,
    pub mime: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobRecord {
    pub key: String,
    pub data: Vec<u8>,
    pub mime: String,
    pub size: i64,
    pub created_at: NaiveDateTime,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListedBlob {
    pub key: String,
    pub size: i64,
    pub mime: String,
    pub created_at: NaiveDateTime,
}

/// A blob that is not yet uploaded to a peer, with its byte size.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingBlobUpload {
    pub key: String,
    pub size: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDocInventory {
    pub doc_id: String,
    pub timestamp: i64,
    pub lifecycle: Option<String>,
    pub lifecycle_changed_at: Option<i64>,
    #[serde(default)]
    pub pending_create: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerWorkspaceState {
    pub cache_token: i64,
    pub ready: bool,
    pub docs: Vec<WorkspaceDocInventory>,
    pub clocks: HashMap<String, i64>,
}
