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

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{ColumnIndex, Pool, QueryBuilder, Row, Sqlite, sqlite::SqliteRow};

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

/// Decode a SQLite `TIMESTAMP` column as UTC `NaiveDateTime`, honoring RFC 3339 offsets, `Z`,
/// space-separated `sqlx` text, and integer epoch defaults.
pub(crate) fn decode_sqlite_timestamp<I>(
    row: &SqliteRow,
    index: I,
) -> Result<NaiveDateTime, sqlx::Error>
where
    I: ColumnIndex<SqliteRow>,
{
    row.try_get::<DateTime<Utc>, _>(index)
        .map(|dt| dt.naive_utc())
}

/// Decode a nullable SQLite `TIMESTAMP` column as `Option<NaiveDateTime>` in UTC.
pub(crate) fn decode_opt_sqlite_timestamp<I>(
    row: &SqliteRow,
    index: I,
) -> Result<Option<NaiveDateTime>, sqlx::Error>
where
    I: ColumnIndex<SqliteRow>,
{
    row.try_get::<Option<DateTime<Utc>>, _>(index)
        .map(|opt| opt.map(|dt| dt.naive_utc()))
}

/// Return `base_ts`, or 1 ms after `prev_clock` when `prev_clock >= base_ts`, failing on overflow.
pub(crate) fn next_monotonic_clock(
    prev_clock: Option<NaiveDateTime>,
    base_ts: NaiveDateTime,
) -> crate::error::StoreResult<NaiveDateTime> {
    match prev_clock {
        Some(clock_ts) if clock_ts >= base_ts => clock_ts
            .checked_add_signed(chrono::Duration::milliseconds(1))
            .ok_or_else(|| {
                crate::error::StoreError::InvalidProtocol("document clock overflowed".into())
            }),
        _ => Ok(base_ts),
    }
}

/// Delete rows of `doc_id` from `updates` whose decoded UTC `created_at` appears in `timestamps`.
/// Returns `StoreError::ConcurrentModification` without deleting any row if any requested UTC
/// instant has more stored encodings than requested, preventing accidental deletion of an unmerged
/// concurrent update written under an alternate timestamp encoding.
pub(super) async fn delete_updates_matching_timestamps(
    pool: &Pool<Sqlite>,
    doc_id: &str,
    timestamps: &[NaiveDateTime],
) -> crate::error::StoreResult<u32> {
    if timestamps.is_empty() {
        return Ok(0);
    }
    let mut requested: HashMap<NaiveDateTime, usize> = HashMap::new();
    for &ts in timestamps {
        *requested.entry(ts).or_insert(0) += 1;
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let rows = sqlx::query("SELECT rowid, created_at FROM updates WHERE doc_id = ?")
        .bind(doc_id)
        .fetch_all(&mut *tx)
        .await?;
    let mut candidates: HashMap<NaiveDateTime, Vec<i64>> = HashMap::new();
    for row in &rows {
        let ts = decode_sqlite_timestamp(row, 1)?;
        if requested.contains_key(&ts) {
            candidates
                .entry(ts)
                .or_default()
                .push(row.try_get::<i64, _>(0)?);
        }
    }
    for (ts, rowids) in &candidates {
        if rowids.len() > requested[ts] {
            return Err(crate::error::StoreError::ConcurrentModification);
        }
    }
    let rowids: Vec<i64> = candidates.into_values().flatten().collect();
    let mut deleted = 0u32;
    for chunk in rowids.chunks(450) {
        let mut qb = QueryBuilder::<Sqlite>::new("DELETE FROM updates WHERE rowid IN (");
        let mut separated = qb.separated(", ");
        for &rowid in chunk {
            separated.push_bind(rowid);
        }
        qb.push(");");
        deleted =
            deleted.saturating_add(qb.build().execute(&mut *tx).await?.rows_affected() as u32);
    }
    tx.commit().await?;
    Ok(deleted)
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
