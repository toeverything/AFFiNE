//! `peer_clocks.pushed_clock` advance. SQLite is the only clock writer: each update row takes
//! the event time or 1 ms after the document clock, whichever is later. A flush advances
//! `pushed_clock` inside its write transaction from row metadata alone. Content checks for gaps
//! of other writers run in a separate deferred transaction.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
};

use blocksuite_playground_doc::crdt_v1::TRUSTED_INTEGRATION_MAX_STEPS;
use chrono::{DateTime, NaiveDateTime};
use sqlx::{QueryBuilder, Row, Sqlite};
use y_octo::{
    DeleteSet, Doc, DocOptions, OrderRange, StateVector, Update, diff_update_v1,
    encode_state_vector_from_update_v1, validate_update_v1,
};

use super::{
    SqliteDocStorage,
    doc::is_empty_update,
    receipts::{reconcile_watermark_with_pushed_on_tx, reconcile_watermarks_with_pushed_on_tx},
    scope::parse_scoped_peer_key,
};
use crate::{
    AccountScope, LocalSeq,
    error::{StoreError, StoreResult},
};

/// Event time and peer proof of one update row that a session flush writes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpdateStamp {
    /// Event time in Unix ms. `None` uses the flush time.
    pub event_ms: Option<i64>,
    /// True when the sync peer holds the row content: content that came from the peer, or a
    /// local push that the peer acknowledged.
    pub held_by_peer: bool,
    /// Optional monotonic local commit sequence bound to this update row for durable
    /// [`crate::CommitReceipt`] watermark tracking.
    pub local_seq: Option<LocalSeq>,
}

/// Clock slot of one committed update row: the document clock was `prev_clock` before the
/// write, and the row took `timestamp`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommittedRow {
    pub doc_id: String,
    pub prev_clock: Option<NaiveDateTime>,
    pub timestamp: NaiveDateTime,
}

/// Sync peer side of a session flush.
#[derive(Clone, Copy, Debug)]
pub struct PeerProof<'a> {
    pub peer: &'a str,
    /// Rows of earlier flushes that the peer now holds.
    pub held_rows: &'a [CommittedRow],
    /// Documents whose whole in-memory state the peer holds.
    pub held_doc_ids: &'a [String],
    /// Contiguous acknowledged `LocalSeq` prefixes per document from the sync coordinator.
    pub acked_seq_prefixes: &'a [(String, LocalSeq)],
}

/// Result of a session flush.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionCommit {
    /// One entry for each input update: its committed slot, or `None` when the update is empty
    /// or its document is deleted.
    pub rows: Vec<Option<CommittedRow>>,
    /// `pushed_clock` after the commit for each document with a peer-held row or in
    /// `PeerProof::held_doc_ids`.
    pub pushed_clocks: BTreeMap<String, Option<NaiveDateTime>>,
    /// Documents of `pushed_clocks` that still have rows newer than `pushed_clock`.
    pub behind_doc_ids: Vec<String>,
}

impl SessionCommit {
    pub fn committed_row_count(&self) -> usize {
        self.rows.iter().flatten().count()
    }
}

/// Outcome of a content-checked `pushed_clock` advance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckedAdvance {
    Advanced(NaiveDateTime),
    /// The oldest row newer than `pushed_clock` has a change outside the given state.
    Unchanged,
    /// Another connection wrote first. Nothing changed, so the caller tries again later.
    Busy,
}

/// The frozen schema stores a missing `pushed_clock` as integer `0`, which reads as the epoch.
fn pushed_or_none(clock: Option<NaiveDateTime>) -> Option<NaiveDateTime> {
    clock.filter(|ts| *ts != DateTime::UNIX_EPOCH.naive_utc())
}

fn is_busy(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db
        .code()
        .and_then(|code| code.parse::<u32>().ok())
        .is_some_and(|code| code & 0xFF == 5))
}

pub(super) async fn read_pushed_clock(
    conn: &mut sqlx::SqliteConnection,
    peer: &str,
    doc_id: &str,
) -> StoreResult<Option<NaiveDateTime>> {
    let clock = sqlx::query("SELECT pushed_clock FROM peer_clocks WHERE peer = $1 AND doc_id = $2")
        .bind(peer)
        .bind(doc_id)
        .fetch_optional(&mut *conn)
        .await?
        .map(|row| super::decode_opt_sqlite_timestamp(&row, 0))
        .transpose()?
        .flatten();
    Ok(pushed_or_none(clock))
}

pub(super) const UPSERT_PUSHED_CLOCK: &str = "INSERT INTO peer_clocks (peer, doc_id, pushed_clock) \
     VALUES ($1, $2, $3) ON CONFLICT(peer, doc_id) DO UPDATE SET pushed_clock = excluded.pushed_clock";

const SQLITE_IN_CHUNK: usize = 450;
const SQLITE_UPSERT_CHUNK: usize = 300;

fn push_in<'a, T>(qb: &mut QueryBuilder<Sqlite>, values: &'a [T])
where
    T: sqlx::Encode<'a, Sqlite> + sqlx::Type<Sqlite> + Copy,
{
    qb.push(" IN (");
    let mut list = qb.separated(", ");
    for &value in values {
        list.push_bind(value);
    }
    qb.push(")");
}

fn next_pushed_clock(
    start: Option<NaiveDateTime>,
    rows: &mut [&CommittedRow],
) -> Option<NaiveDateTime> {
    rows.sort_by_key(|row| row.timestamp);
    let mut pushed = start;
    for row in rows {
        if pushed.is_some_and(|clock| row.timestamp <= clock) {
            continue;
        }
        if pushed != row.prev_clock {
            break;
        }
        pushed = Some(row.timestamp);
    }
    pushed
}

fn max_acked_prefix(acked_seq_prefixes: &[(String, LocalSeq)], doc_id: &str) -> Option<LocalSeq> {
    acked_seq_prefixes
        .iter()
        .filter_map(|(id, seq)| (id == doc_id).then_some(*seq))
        .max_by_key(|seq| seq.0)
}

/// Advance `pushed_clock` of `peer` along `held` rows inside the write transaction of a flush.
/// A row moves `pushed_clock` only when it took the slot right after it, so the row is the only
/// one between the two clocks. Reads `peer_clocks` and `clocks` in batches and no row data.
pub(super) async fn advance_on_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    proof: PeerProof<'_>,
    scope: Option<&AccountScope>,
    held: &[&CommittedRow],
    deleted: &HashSet<&str>,
) -> StoreResult<(BTreeMap<String, Option<NaiveDateTime>>, Vec<String>)> {
    let mut by_doc: BTreeMap<&str, Vec<&CommittedRow>> = BTreeMap::new();
    for row in held {
        by_doc.entry(row.doc_id.as_str()).or_default().push(row);
    }
    for doc_id in proof.held_doc_ids {
        by_doc.entry(doc_id.as_str()).or_default();
    }
    let live_docs: Vec<&str> = by_doc
        .keys()
        .copied()
        .filter(|doc_id| !deleted.contains(doc_id))
        .collect();
    if live_docs.is_empty() {
        return Ok((BTreeMap::new(), Vec::new()));
    }
    let peer = proof.peer;
    if live_docs.len() == 1 {
        let doc_id = live_docs[0];
        let mut rows = by_doc.remove(doc_id).unwrap_or_default();
        let start = read_pushed_clock(tx, peer, doc_id).await?;
        let mut pushed = next_pushed_clock(start, &mut rows);
        if let Some(clock) = pushed.filter(|_| pushed != start) {
            sqlx::query(UPSERT_PUSHED_CLOCK)
                .bind(peer)
                .bind(doc_id)
                .bind(clock)
                .execute(&mut **tx)
                .await?;
            if let Some(scope) = scope {
                let acked_prefix = max_acked_prefix(proof.acked_seq_prefixes, doc_id);
                pushed =
                    reconcile_watermark_with_pushed_on_tx(tx, scope, doc_id, clock, acked_prefix)
                        .await?
                        .or(pushed);
            }
        }
        let doc_clock: Option<NaiveDateTime> =
            sqlx::query("SELECT timestamp FROM clocks WHERE doc_id = $1")
                .bind(doc_id)
                .fetch_optional(&mut **tx)
                .await?
                .map(|row| super::decode_sqlite_timestamp(&row, 0))
                .transpose()?;
        let mut behind = Vec::new();
        if doc_clock.is_some_and(|clock| pushed.is_none_or(|p| p < clock)) {
            behind.push(doc_id.to_string());
        }
        let mut pushed_clocks = BTreeMap::new();
        pushed_clocks.insert(doc_id.to_string(), pushed);
        return Ok((pushed_clocks, behind));
    }

    let mut pushed_map: HashMap<String, Option<NaiveDateTime>> =
        HashMap::with_capacity(live_docs.len());
    for chunk in live_docs.chunks(SQLITE_IN_CHUNK) {
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT doc_id, pushed_clock FROM peer_clocks WHERE peer = ",
        );
        qb.push_bind(peer);
        qb.push(" AND doc_id");
        push_in(&mut qb, chunk);
        for row in qb.build().fetch_all(&mut **tx).await? {
            let doc_id: String = row.try_get(0)?;
            let clock = super::decode_opt_sqlite_timestamp(&row, 1)?;
            pushed_map.insert(doc_id, pushed_or_none(clock));
        }
    }

    let mut clock_map: HashMap<String, NaiveDateTime> = HashMap::with_capacity(live_docs.len());
    for chunk in live_docs.chunks(SQLITE_IN_CHUNK) {
        let mut qb =
            QueryBuilder::<Sqlite>::new("SELECT doc_id, timestamp FROM clocks WHERE doc_id");
        push_in(&mut qb, chunk);
        for row in qb.build().fetch_all(&mut **tx).await? {
            let doc_id: String = row.try_get(0)?;
            let ts = super::decode_sqlite_timestamp(&row, 1)?;
            clock_map.insert(doc_id, ts);
        }
    }

    let mut pushed_clocks = BTreeMap::new();
    let mut upserts: Vec<(&str, NaiveDateTime)> = Vec::new();
    for (doc_id, mut rows) in by_doc {
        if deleted.contains(doc_id) {
            continue;
        }
        let start = pushed_map.get(doc_id).copied().flatten();
        let pushed = next_pushed_clock(start, &mut rows);
        if let Some(clock) = pushed.filter(|_| pushed != start) {
            upserts.push((doc_id, clock));
        }
        pushed_clocks.insert(doc_id.to_string(), pushed);
    }

    for chunk in upserts.chunks(SQLITE_UPSERT_CHUNK) {
        let mut qb =
            QueryBuilder::<Sqlite>::new("INSERT INTO peer_clocks (peer, doc_id, pushed_clock) ");
        qb.push_values(chunk, |mut b, &(doc_id, clock)| {
            b.push_bind(peer).push_bind(doc_id).push_bind(clock);
        });
        qb.push(" ON CONFLICT(peer, doc_id) DO UPDATE SET pushed_clock = excluded.pushed_clock");
        qb.build().execute(&mut **tx).await?;
    }
    if let Some(scope) = scope {
        if let &[(doc_id, clock)] = upserts.as_slice() {
            let acked_prefix = max_acked_prefix(proof.acked_seq_prefixes, doc_id);
            if let Some(reconciled) =
                reconcile_watermark_with_pushed_on_tx(tx, scope, doc_id, clock, acked_prefix)
                    .await?
                && let Some(slot) = pushed_clocks.get_mut(doc_id)
            {
                *slot = Some(reconciled);
            }
        } else if !upserts.is_empty() {
            let acked = proof.acked_seq_prefixes;
            for (doc_id, reconciled) in
                reconcile_watermarks_with_pushed_on_tx(tx, scope, &upserts, acked).await?
            {
                if let Some(slot) = pushed_clocks.get_mut(doc_id) {
                    *slot = Some(reconciled);
                }
            }
        }
    }

    let mut behind = Vec::new();
    for (doc_id, &pushed) in &pushed_clocks {
        if clock_map
            .get(doc_id.as_str())
            .is_some_and(|clock| pushed.is_none_or(|p| p < *clock))
        {
            behind.push(doc_id.clone());
        }
    }
    Ok((pushed_clocks, behind))
}

/// True when the sorted, disjoint ranges of `existing` cover all of `needle`.
fn order_range_covers(existing: &OrderRange, needle: Range<u64>) -> bool {
    let mut covered = needle.start;
    for range in existing {
        if covered >= needle.end {
            break;
        }
        if range.end <= covered {
            continue;
        }
        if range.start > covered {
            return false;
        }
        covered = range.end;
    }
    covered >= needle.end
}

/// Structs and deletions of the document that the peer state holds.
struct HeldState {
    state: StateVector,
    state_v1: Vec<u8>,
    /// Read from the document on the first row with deletions.
    deleted: Option<DeleteSet>,
}

impl HeldState {
    /// True when the state holds all structs and deletions in `update`. The diff against
    /// the state vector finds structs outside the state without a document apply. Deletions are
    /// compared with the deleted ranges of the document. A deletion that the state vector does
    /// not reach goes to the pending part of the diff and fails the check.
    fn contains(&mut self, doc: &Doc, update: &[u8]) -> bool {
        let Ok(diff) = diff_update_v1(update, &self.state_v1) else {
            return false;
        };
        if is_empty_update(&diff) {
            return true;
        }
        if diff.first() != Some(&0) {
            return false;
        }
        let Ok(mut deletes) = Update::decode_v1(&diff) else {
            return false;
        };
        let deleted = self.deleted.get_or_insert_with(|| doc.get_delete_sets());
        let all_deleted = deletes
            .delete_set_iter(self.state.clone())
            .all(|(client, range)| {
                deleted
                    .get(&client)
                    .is_some_and(|existing| order_range_covers(existing, range))
            });
        all_deleted && deletes.is_pending_empty()
    }
}

/// True when `doc` already holds every struct and every deletion of `update`. Applies `update`
/// and encodes the whole document again.
fn doc_contains_update(doc: &mut Doc, encoded: &[u8], update: &[u8]) -> bool {
    let state = doc.get_state_vector();
    let structs_known = encode_state_vector_from_update_v1(update)
        .and_then(StateVector::decode_v1)
        .is_ok_and(|sv| sv.iter().all(|(client, clock)| state.get(client) >= *clock));
    structs_known
        && doc.apply_update_from_binary_v1(update).is_ok()
        && doc.encode_update_v1().is_ok_and(|after| after == encoded)
}

/// Newest timestamp of the oldest run of rows that `contains` accepts. Rows that share one
/// timestamp pass or fail together, because `pushed_clock` holds whole timestamps.
fn held_run(
    rows: &[(NaiveDateTime, Vec<u8>)],
    mut contains: impl FnMut(&[u8]) -> bool,
) -> Option<NaiveDateTime> {
    let mut held = None;
    let mut batch_ts = None;
    for (ts, data) in rows {
        if batch_ts != Some(*ts) {
            held = batch_ts;
            batch_ts = Some(*ts);
        }
        if !is_empty_update(data) && !contains(data) {
            return held;
        }
    }
    batch_ts
}

/// Newest timestamp of the oldest run of rows that `state_v1` contains. The state vector and
/// the deleted ranges of the document answer the check. A state with a gap keeps structs in
/// the pending part of the document, which these two do not show, so that state uses the
/// apply and encode check.
fn held_through(
    doc_id: &str,
    state_v1: &[u8],
    rows: &[(NaiveDateTime, Vec<u8>)],
) -> Option<NaiveDateTime> {
    if rows.is_empty() {
        return None;
    }
    if rows.iter().all(|(_, data)| is_empty_update(data)) {
        validate_update_v1(state_v1).ok()?;
        return rows.last().map(|(ts, _)| *ts);
    }
    let mut doc = DocOptions::from_identity(1, doc_id.to_string())
        .build()
        .with_max_remote_integration_steps(TRUSTED_INTEGRATION_MAX_STEPS);
    doc.apply_update_from_binary_v1(state_v1).ok()?;
    if doc.has_pending_updates() {
        let encoded = doc.encode_update_v1().ok()?;
        return held_run(rows, |data| doc_contains_update(&mut doc, &encoded, data));
    }
    let state = doc.get_state_vector();
    let mut held_state = HeldState {
        state_v1: state.encode_v1().ok()?,
        state,
        deleted: None,
    };
    held_run(rows, |data| held_state.contains(&doc, data))
}

/// Read the metadata of `doc_id` rows newer than `pushed_clock` of `peer`, fetch only those
/// row payloads inside the same deferred transaction, and return the newest timestamp up to which
/// `state_v1` contains them.
async fn held_on_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    peer: &str,
    doc_id: &str,
    state_v1: &[u8],
) -> StoreResult<Option<NaiveDateTime>> {
    let pushed = read_pushed_clock(tx, peer, doc_id).await?;
    let meta_rows = sqlx::query(
        "SELECT 0 AS kind, 0 AS rowid, updated_at AS ts FROM snapshots WHERE doc_id = $1 \
         UNION ALL SELECT 1 AS kind, rowid, created_at AS ts FROM updates WHERE doc_id = $1",
    )
    .bind(doc_id)
    .fetch_all(&mut **tx)
    .await?;
    // Compare decoded times in Rust: SQLite orders every INTEGER before every TEXT.
    let mut newer_meta = Vec::new();
    for row in &meta_rows {
        let ts = super::decode_sqlite_timestamp(row, "ts")?;
        if pushed.is_none_or(|clock| ts > clock) {
            let kind: i64 = row.try_get("kind")?;
            let rowid: i64 = row.try_get("rowid")?;
            newer_meta.push((ts, kind, rowid));
        }
    }
    if newer_meta.is_empty() {
        return Ok(None);
    }
    newer_meta.sort_by_key(|&(ts, kind, rowid)| (ts, kind, rowid));
    let has_snapshot = newer_meta.iter().any(|&(_, kind, _)| kind == 0);
    let mut snap_data = if has_snapshot {
        let data: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT data FROM snapshots WHERE doc_id = $1")
                .bind(doc_id)
                .fetch_optional(&mut **tx)
                .await?;
        Some(data.ok_or(StoreError::ConcurrentModification)?)
    } else {
        None
    };
    let update_rowids: Vec<i64> = newer_meta
        .iter()
        .filter_map(|&(_, kind, rowid)| (kind == 1).then_some(rowid))
        .collect();
    let mut single_update: Option<(i64, Vec<u8>)> = None;
    let mut update_map: HashMap<i64, Vec<u8>> = HashMap::new();
    if update_rowids.len() == 1 {
        let row = sqlx::query("SELECT rowid, data FROM updates WHERE rowid = $1")
            .bind(update_rowids[0])
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(StoreError::ConcurrentModification)?;
        single_update = Some((row.try_get(0)?, row.try_get(1)?));
    } else if update_rowids.len() > 1 {
        update_map.reserve(update_rowids.len());
        for chunk in update_rowids.chunks(SQLITE_IN_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new("SELECT rowid, data FROM updates WHERE rowid");
            push_in(&mut qb, chunk);
            for row in qb.build().fetch_all(&mut **tx).await? {
                update_map.insert(row.try_get(0)?, row.try_get(1)?);
            }
        }
    }
    let mut newer = Vec::with_capacity(newer_meta.len());
    for (ts, kind, rowid) in newer_meta {
        let data = if kind == 0 {
            snap_data.take().ok_or(StoreError::ConcurrentModification)?
        } else if let Some((id, data)) = single_update.take() {
            if id != rowid {
                return Err(StoreError::ConcurrentModification);
            }
            data
        } else {
            update_map
                .remove(&rowid)
                .ok_or(StoreError::ConcurrentModification)?
        };
        newer.push((ts, data));
    }
    Ok(held_through(doc_id, state_v1, &newer))
}

/// Write `held` as `pushed_clock` in the transaction that read the rows, and commit.
async fn write_checked_advance(
    mut tx: sqlx::Transaction<'_, sqlx::Sqlite>,
    peer: &str,
    doc_id: &str,
    held: NaiveDateTime,
    acked_prefix: Option<LocalSeq>,
) -> StoreResult<CheckedAdvance> {
    let write = sqlx::query(UPSERT_PUSHED_CLOCK)
        .bind(peer)
        .bind(doc_id)
        .bind(held)
        .execute(&mut *tx)
        .await;
    match write {
        Err(err) if is_busy(&err) => return Ok(CheckedAdvance::Busy),
        other => {
            other?;
        }
    }
    let mut final_pushed = held;
    if let Some(scope) = parse_scoped_peer_key(peer) {
        match reconcile_watermark_with_pushed_on_tx(&mut tx, &scope, doc_id, held, acked_prefix)
            .await
        {
            Ok(Some(newer)) => final_pushed = newer,
            Ok(None) => {}
            Err(StoreError::Sqlx(err)) if is_busy(&err) => return Ok(CheckedAdvance::Busy),
            Err(err) => return Err(err),
        }
    }
    match tx.commit().await {
        Err(err) if is_busy(&err) => Ok(CheckedAdvance::Busy),
        other => {
            other?;
            Ok(CheckedAdvance::Advanced(final_pushed))
        }
    }
}

impl SqliteDocStorage {
    /// Advance `pushed_clock` of `peer` for `doc_id` over the oldest rows newer than it that
    /// `state_v1` contains. One deferred transaction reads the rows and writes the clock, so the
    /// write fails with `SQLITE_BUSY_SNAPSHOT` when another connection changed a row after the
    /// read. The check runs without the write lock, and a conflict returns
    /// [`CheckedAdvance::Busy`] with nothing written.
    pub async fn advance_pushed_clock_with_state(
        &self,
        peer: &str,
        doc_id: &str,
        state_v1: &[u8],
    ) -> StoreResult<CheckedAdvance> {
        self.advance_pushed_clock_with_state_and_prefix(peer, doc_id, state_v1, None)
            .await
    }

    /// Check the document state and also apply proof of a continuous push sequence.
    pub async fn advance_pushed_clock_with_state_and_prefix(
        &self,
        peer: &str,
        doc_id: &str,
        state_v1: &[u8],
        acked_prefix: Option<LocalSeq>,
    ) -> StoreResult<CheckedAdvance> {
        let mut tx = match self.pool.begin().await {
            Err(err) if is_busy(&err) => return Ok(CheckedAdvance::Busy),
            other => other?,
        };
        match held_on_tx(&mut tx, peer, doc_id, state_v1).await {
            Ok(Some(held)) => write_checked_advance(tx, peer, doc_id, held, acked_prefix).await,
            Ok(None) => Ok(CheckedAdvance::Unchanged),
            Err(StoreError::Sqlx(err)) if is_busy(&err) => Ok(CheckedAdvance::Busy),
            Err(err) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::{DocRecord, millis_to_naive_utc};

    /// Returns `(held, outside)`: the peer holds `held`, and `outside` is a concurrent change of
    /// another writer that the peer does not hold.
    fn held_and_outside_updates() -> (Vec<u8>, Vec<u8>) {
        let doc = DocOptions::from_identity(1, "doc-same-ms".into()).build();
        let mut text = doc.get_or_create_text("content").unwrap();
        text.insert(0, "held").unwrap();
        let other = DocOptions::from_identity(2, "doc-same-ms".into()).build();
        let mut other_text = other.get_or_create_text("content").unwrap();
        other_text.insert(0, "outside").unwrap();
        (
            doc.encode_update_v1().unwrap(),
            other.encode_update_v1().unwrap(),
        )
    }

    async fn insert_snapshot(storage: &SqliteDocStorage, data: &[u8], at: NaiveDateTime) {
        sqlx::query(
            "INSERT INTO snapshots (doc_id, data, created_at, updated_at) \
             VALUES ('doc-same-ms', $1, $2, $2)",
        )
        .bind(data)
        .bind(at)
        .execute(&storage.pool)
        .await
        .unwrap();
    }

    /// The apply and encode check for every row, as a reference for [`held_through`].
    fn held_through_reencoded(
        state_v1: &[u8],
        rows: &[(NaiveDateTime, Vec<u8>)],
    ) -> Option<NaiveDateTime> {
        let mut doc = DocOptions::from_identity(1, "doc-ref".into()).build();
        doc.apply_update_from_binary_v1(state_v1).ok()?;
        let encoded = doc.encode_update_v1().ok()?;
        held_run(rows, |data| doc_contains_update(&mut doc, &encoded, data))
    }

    /// Applies `edit` to `doc` and returns the update since the state before the edit.
    fn edit(doc: &Doc, edit: impl FnOnce(&mut y_octo::Text)) -> Vec<u8> {
        let before = doc.get_state_vector();
        edit(&mut doc.get_or_create_text("content").unwrap());
        doc.encode_state_as_update_v1(&before).unwrap()
    }

    /// A document state that `updates` give.
    fn state_of(updates: &[&[u8]]) -> Vec<u8> {
        let mut doc = DocOptions::from_identity(1, "doc-state".into()).build();
        for update in updates {
            doc.apply_update_from_binary_v1(update).unwrap();
        }
        doc.encode_update_v1().unwrap()
    }

    #[test]
    fn held_through_matches_the_reencode_check_for_typing_deletions_and_gaps() {
        let doc = DocOptions::from_identity(1, "doc-a".into()).build();
        let abc = edit(&doc, |t| t.insert(0, "abc").unwrap());
        let def = edit(&doc, |t| t.insert(3, "def").unwrap());
        let del_cde = edit(&doc, |t| t.remove(2, 3).unwrap());
        let ghi = edit(&doc, |t| t.insert(3, "ghi").unwrap());
        let other = DocOptions::from_identity(2, "doc-a".into()).build();
        let xyz = edit(&other, |t| t.insert(0, "xyz").unwrap());
        let del_x = edit(&other, |t| t.remove(0, 1).unwrap());
        // Deletes clock 2 of client 1 only.
        let mut c_deleted = DocOptions::from_identity(3, "doc-a".into()).build();
        c_deleted.apply_update_from_binary_v1(&abc).unwrap();
        let del_c = edit(&c_deleted, |t| t.remove(2, 1).unwrap());
        assert!(def[0] != 0 && del_cde[0] == 0 && del_x[0] == 0);

        let ms = millis_to_naive_utc;
        let typed = [(ms(1), abc.clone()), (ms(2), def.clone())];
        let deleted = [
            (ms(1), abc.clone()),
            (ms(2), def.clone()),
            (ms(3), del_cde.clone()),
        ];
        // (case, state, rows, expected, state has a gap)
        let cases: [(
            &str,
            Vec<u8>,
            &[(NaiveDateTime, Vec<u8>)],
            Option<i64>,
            bool,
        ); 11] = [
            (
                "typing held",
                state_of(&[&abc, &def]),
                &typed,
                Some(2),
                false,
            ),
            (
                "typing at a nonzero clock not held",
                state_of(&[&abc]),
                &typed,
                Some(1),
                false,
            ),
            (
                "typing of one timestamp",
                state_of(&[&abc]),
                &[(ms(1), abc.clone()), (ms(1), def.clone())],
                None,
                false,
            ),
            (
                "deletion held",
                state_of(&[&abc, &def, &del_cde]),
                &deleted,
                Some(3),
                false,
            ),
            (
                "deletion not held",
                state_of(&[&abc, &def]),
                &deleted,
                Some(2),
                false,
            ),
            (
                "deletion held in part",
                state_of(&[&abc, &def, &del_c]),
                &deleted,
                Some(2),
                false,
            ),
            (
                "deletion past the state clock",
                state_of(&[&abc, &del_c]),
                &[(ms(1), del_cde.clone())],
                None,
                false,
            ),
            (
                "deletion of an unknown client",
                state_of(&[&abc, &def]),
                &[(ms(1), del_x.clone())],
                None,
                false,
            ),
            (
                "deletion of a second client held",
                state_of(&[&abc, &xyz, &del_x]),
                &[(ms(1), xyz.clone()), (ms(2), del_x.clone())],
                Some(2),
                false,
            ),
            (
                "state with a gap",
                ghi.clone(),
                &[(ms(1), ghi.clone()), (ms(2), abc.clone())],
                Some(1),
                true,
            ),
            (
                "invalid row",
                state_of(&[&abc]),
                &[(ms(1), abc.clone()), (ms(2), vec![1, 2, 3])],
                Some(1),
                false,
            ),
        ];
        for (case, state, rows, expected, gap) in cases {
            let mut probe = DocOptions::from_identity(1, "doc-a".into()).build();
            probe.apply_update_from_binary_v1(&state).unwrap();
            assert_eq!(probe.has_pending_updates(), gap, "{case}");
            let expected = expected.map(ms);
            assert_eq!(
                held_through_reencoded(&state, rows),
                expected,
                "{case}: reference"
            );
            assert_eq!(held_through("doc-a", &state, rows), expected, "{case}");
        }
    }

    #[test]
    fn order_range_covers_needs_every_clock_of_the_needle() {
        let existing = OrderRange::from(vec![0..2, 4..6, 6..9]);
        for (needle, covers) in [
            (0..2, true),
            (1..2, true),
            (4..9, true),
            (5..8, true),
            (0..3, false),
            (1..5, false),
            (3..4, false),
            (8..10, false),
            (9..12, false),
            (3..3, true),
        ] {
            assert_eq!(
                order_range_covers(&existing, needle.clone()),
                covers,
                "{needle:?}"
            );
        }
    }

    #[tokio::test]
    async fn checked_advance_never_passes_an_uncontained_row_of_the_same_millisecond() {
        let (held, outside) = held_and_outside_updates();
        let same_ms = millis_to_naive_utc(5_000);
        // Each case puts the contained row in one table and the uncontained row in the other, so
        // one of the two cases reads the contained row first whatever order SQLite returns.
        for (snapshot, update) in [(&held, &outside), (&outside, &held)] {
            let storage = SqliteDocStorage::new(":memory:");
            storage.connect().await.unwrap();
            insert_snapshot(&storage, snapshot, same_ms).await;
            sqlx::query(
                "INSERT INTO updates (doc_id, data, created_at) VALUES ('doc-same-ms', $1, $2)",
            )
            .bind(update.as_slice())
            .bind(same_ms)
            .execute(&storage.pool)
            .await
            .unwrap();
            let outcome = storage
                .advance_pushed_clock_with_state("server", "doc-same-ms", &held)
                .await
                .unwrap();
            assert_eq!(outcome, CheckedAdvance::Unchanged);
            assert!(
                storage
                    .get_peer_pushed_clock("server", "doc-same-ms")
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn checked_advance_reports_busy_when_another_connection_rewrites_a_checked_row() {
        let dir = std::env::temp_dir().join(format!("checked-advance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ws.db").to_string_lossy().into_owned();
        let checker = SqliteDocStorage::new(path.clone());
        checker.connect().await.unwrap();
        let writer = SqliteDocStorage::new(path);
        writer.connect().await.unwrap();
        let (held, outside) = held_and_outside_updates();
        let at = millis_to_naive_utc(5_000);
        insert_snapshot(&checker, &held, at).await;

        // The checker reads the snapshot that the state contains. Then another connection keeps
        // the timestamp and replaces the data before the checker writes.
        let mut tx = checker.pool.begin().await.unwrap();
        let checked = held_on_tx(&mut tx, "server", "doc-same-ms", &held)
            .await
            .unwrap();
        assert_eq!(checked, Some(at));
        let replaced = DocRecord {
            doc_id: "doc-same-ms".into(),
            bin: outside,
            timestamp: at,
        };
        assert!(writer.set_doc_snapshot(&replaced).await.unwrap());
        let outcome = write_checked_advance(tx, "server", "doc-same-ms", at, None)
            .await
            .unwrap();
        assert_eq!(outcome, CheckedAdvance::Busy);
        assert!(
            checker
                .get_peer_pushed_clock("server", "doc-same-ms")
                .await
                .unwrap()
                .is_none()
        );

        // A new check reads the replaced snapshot and keeps the clock.
        let outcome = checker
            .advance_pushed_clock_with_state("server", "doc-same-ms", &held)
            .await
            .unwrap();
        assert_eq!(outcome, CheckedAdvance::Unchanged);
        checker.close().await;
        writer.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn held_through_validates_state_v1_when_newer_rows_are_empty_updates() {
        let (held, _) = held_and_outside_updates();
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        let t1 = millis_to_naive_utc(1_000);
        let t2 = millis_to_naive_utc(2_000);
        sqlx::query(
            "INSERT INTO updates (doc_id, data, created_at) VALUES ('doc-empty', $1, $2), ('doc-empty', $3, $4)",
        )
        .bind([0_u8, 0].as_slice())
        .bind(t1)
        .bind([].as_slice())
        .bind(t2)
        .execute(&storage.pool)
        .await
        .unwrap();

        let corrupt = storage
            .advance_pushed_clock_with_state("server", "doc-empty", b"corrupt-state")
            .await
            .unwrap();
        assert_eq!(corrupt, CheckedAdvance::Unchanged);
        assert!(
            storage
                .get_peer_pushed_clock("server", "doc-empty")
                .await
                .unwrap()
                .is_none()
        );

        let valid = storage
            .advance_pushed_clock_with_state("server", "doc-empty", &held)
            .await
            .unwrap();
        assert_eq!(valid, CheckedAdvance::Advanced(t2));
        assert_eq!(
            storage
                .get_peer_pushed_clock("server", "doc-empty")
                .await
                .unwrap()
                .map(|c| c.timestamp),
            Some(t2)
        );
    }

    #[tokio::test]
    async fn checked_advance_returns_unchanged_when_all_rows_are_already_pushed() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        let t1 = millis_to_naive_utc(1_000);
        let t2 = millis_to_naive_utc(2_000);
        let large_snap = vec![0xAA_u8; 256 * 1024];
        sqlx::query(
            "INSERT INTO snapshots (doc_id, data, created_at, updated_at) VALUES ('doc-caught-up', $1, $2, $2)",
        )
        .bind(large_snap.as_slice())
        .bind(t1)
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO updates (doc_id, data, created_at) VALUES ('doc-caught-up', $1, $2)",
        )
        .bind(vec![0xBB_u8; 1024].as_slice())
        .bind(t2)
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query(UPSERT_PUSHED_CLOCK)
            .bind("server")
            .bind("doc-caught-up")
            .bind(t2)
            .execute(&storage.pool)
            .await
            .unwrap();

        let outcome = storage
            .advance_pushed_clock_with_state("server", "doc-caught-up", &[0, 0])
            .await
            .unwrap();
        assert_eq!(outcome, CheckedAdvance::Unchanged);
    }

    #[tokio::test]
    async fn advance_on_tx_batch_handles_chunks_epoch_default_and_deletes() {
        let batch_store = SqliteDocStorage::new(":memory:");
        batch_store.connect().await.unwrap();
        let seq_store = SqliteDocStorage::new(":memory:");
        seq_store.connect().await.unwrap();

        let epoch = millis_to_naive_utc(0);
        let t1 = millis_to_naive_utc(1_000);
        let t2 = millis_to_naive_utc(2_000);
        let t3 = millis_to_naive_utc(3_000);
        let doc_ids: Vec<String> = (0..500).map(|i| format!("doc-{i:04}")).collect();
        let mut deleted = HashSet::new();
        let mut held_rows = Vec::new();
        let mut held_doc_ids = Vec::new();

        for (i, doc_id) in doc_ids.iter().enumerate() {
            for store in [&batch_store, &seq_store] {
                sqlx::query("INSERT INTO clocks (doc_id, timestamp) VALUES ($1, $2)")
                    .bind(doc_id)
                    .bind(if i % 5 == 0 { t3 } else { t2 })
                    .execute(&store.pool)
                    .await
                    .unwrap();
                if i % 4 == 0 {
                    // Existing peer_clocks row with default integer 0 (epoch).
                    sqlx::query(UPSERT_PUSHED_CLOCK)
                        .bind("server")
                        .bind(doc_id)
                        .bind(epoch)
                        .execute(&store.pool)
                        .await
                        .unwrap();
                } else if i % 4 == 1 {
                    sqlx::query(UPSERT_PUSHED_CLOCK)
                        .bind("server")
                        .bind(doc_id)
                        .bind(t1)
                        .execute(&store.pool)
                        .await
                        .unwrap();
                }
            }
            if i % 10 == 9 {
                deleted.insert(doc_id.as_str());
            }
            if i % 7 == 0 {
                held_doc_ids.push(doc_id.clone());
                continue;
            }
            let prev = if i % 4 == 1 { Some(t1) } else { None };
            held_rows.push(CommittedRow {
                doc_id: doc_id.clone(),
                prev_clock: prev,
                timestamp: t2,
            });
        }
        let held_refs: Vec<&CommittedRow> = held_rows.iter().collect();
        let proof = PeerProof {
            peer: "server",
            held_rows: &held_rows,
            held_doc_ids: &held_doc_ids,
            acked_seq_prefixes: &[],
        };

        let mut batch_tx = batch_store.pool.begin().await.unwrap();
        let batch_res = advance_on_tx(&mut batch_tx, proof, None, &held_refs, &deleted)
            .await
            .unwrap();
        batch_tx.commit().await.unwrap();

        let mut seq_clocks = BTreeMap::new();
        let mut seq_behind = Vec::new();
        let mut seq_tx = seq_store.pool.begin().await.unwrap();
        for doc_id in &doc_ids {
            let single_held_owned: Vec<CommittedRow> = held_rows
                .iter()
                .filter(|r| r.doc_id == *doc_id)
                .cloned()
                .collect();
            let single_held: Vec<&CommittedRow> = single_held_owned.iter().collect();
            let single_doc_ids = if held_doc_ids.contains(doc_id) {
                vec![doc_id.clone()]
            } else {
                Vec::new()
            };
            let single_proof = PeerProof {
                peer: "server",
                held_rows: &single_held_owned,
                held_doc_ids: &single_doc_ids,
                acked_seq_prefixes: &[],
            };
            let (c, b) = advance_on_tx(&mut seq_tx, single_proof, None, &single_held, &deleted)
                .await
                .unwrap();
            seq_clocks.extend(c);
            seq_behind.extend(b);
        }
        seq_tx.commit().await.unwrap();

        assert_eq!(batch_res.0, seq_clocks);
        assert_eq!(batch_res.1, seq_behind);
        for doc_id in &doc_ids {
            assert_eq!(
                batch_store
                    .get_peer_pushed_clock("server", doc_id)
                    .await
                    .unwrap(),
                seq_store
                    .get_peer_pushed_clock("server", doc_id)
                    .await
                    .unwrap(),
                "mismatch for {doc_id}"
            );
        }
    }

    /// Seeds one document of [`advance_on_tx_scoped_batch_matches_one_document_advances`]:
    /// 0 no ledger row, 1 settled at seq 5, 2 a partial settle that pushes further, 3 a full
    /// settle, 4 a foreign `inventory_kind`, 5 a null ledger.
    async fn seed_ledger(storage: &SqliteDocStorage, ledger_peer: &str, doc_id: &str, kind: u8) {
        use crate::sqlite::receipts::{ContiguousSeqWatermark, PendingSeqSlot};
        let slot = |prev: Option<i64>, ts: i64| PendingSeqSlot {
            prev_clock_ms: prev,
            timestamp_ms: ts,
        };
        let watermark = |acked: u64, pending: &[(u64, PendingSeqSlot)], ooo: &[u64]| {
            let watermark = ContiguousSeqWatermark {
                contiguous_acked_seq: Some(acked),
                pending_commits: pending.iter().copied().collect(),
                out_of_order_acked_seqs: ooo.iter().copied().collect(),
            };
            Some(serde_json::to_string(&watermark).unwrap())
        };
        let (row_kind, lifecycle) = match kind {
            0 => return,
            1 => ("receipt_watermark", watermark(5, &[], &[])),
            2 => {
                let pending = [
                    (2, slot(None, 1000)),
                    (3, slot(Some(1000), 1001)),
                    (5, slot(Some(1002), 1003)),
                ];
                ("receipt_watermark", watermark(1, &pending, &[3]))
            }
            3 => (
                "receipt_watermark",
                watermark(1, &[(2, slot(None, 1000))], &[]),
            ),
            4 => ("doc", Some("live".to_string())),
            _ => ("receipt_watermark", None),
        };
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, inventory_kind, lifecycle, cache_token) \
             VALUES ($1, $2, $3, $4, 7)",
        )
        .bind(ledger_peer)
        .bind(doc_id)
        .bind(row_kind)
        .bind(lifecycle)
        .execute(&storage.pool)
        .await
        .unwrap();
    }

    async fn quoted_peer_clocks(storage: &SqliteDocStorage) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT quote(peer) || '|' || quote(doc_id) || '|' || quote(remote_clock) || '|' || \
             quote(pulled_remote_clock) || '|' || quote(pushed_clock) || '|' || \
             quote(inventory_kind) || '|' || quote(lifecycle) || '|' || \
             quote(lifecycle_changed_at) || '|' || quote(pending_create) || '|' || \
             quote(inventory_ready) || '|' || quote(cache_token) \
             FROM peer_clocks ORDER BY peer, doc_id",
        )
        .fetch_all(&storage.pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn advance_on_tx_scoped_batch_matches_one_document_advances() {
        let scope = AccountScope {
            origin: crate::CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "user-1".into(),
        };
        let peer = crate::sqlite::scope::scoped_peer_key(&scope);
        let ledger_peer = crate::sqlite::scope::receipt_ledger_peer_key(&scope);
        type Prefixes = fn(usize) -> Vec<u64>;
        // (case, documents, ledger kind of a document, acked prefixes of a document,
        // documents advance, written receipt watermark rows or `None` to skip the count)
        let cases: [(&str, usize, fn(usize) -> u8, Prefixes, bool, Option<usize>); 10] = [
            ("no row with prefix", 3, |_| 0, |_| vec![3], true, Some(3)),
            ("no row without prefix", 3, |_| 0, |_| vec![], true, Some(0)),
            (
                "settled with stale or equal prefix",
                3,
                |_| 1,
                |i| vec![5 - i as u64 % 2],
                true,
                Some(0),
            ),
            (
                "partial and full settle",
                4,
                |i| 2 + i as u8 % 2,
                |_| vec![],
                true,
                Some(4),
            ),
            (
                "duplicate prefixes take the max",
                4,
                |i| [0, 2][i % 2],
                |_| vec![2, 7, 4],
                true,
                Some(4),
            ),
            (
                "foreign kind and null ledger",
                4,
                |i| 4 + i as u8 % 2,
                |i| vec![i as u64],
                true,
                Some(4),
            ),
            (
                "across chunks",
                500,
                |i| (i % 6) as u8,
                |i| vec![i as u64 % 3; i % 3],
                true,
                None,
            ),
            ("no upserts", 3, |_| 2, |_| vec![4], false, Some(0)),
            ("one document", 1, |_| 2, |_| vec![], true, Some(1)),
            (
                "one document with prefix",
                1,
                |_| 0,
                |_| vec![1, 6],
                true,
                Some(1),
            ),
        ];
        for (case, docs, kind, prefixes, advance, watermark_rows) in cases {
            let stores = [
                SqliteDocStorage::new(":memory:"),
                SqliteDocStorage::new(":memory:"),
            ];
            let doc_ids: Vec<String> = (0..docs).map(|i| format!("doc-{i:04}")).collect();
            let mut acked = Vec::new();
            for store in &stores {
                store.connect().await.unwrap();
                for (i, doc_id) in doc_ids.iter().enumerate() {
                    seed_ledger(store, &ledger_peer, doc_id, kind(i)).await;
                    sqlx::query("INSERT INTO clocks (doc_id, timestamp) VALUES ($1, $2)")
                        .bind(doc_id)
                        .bind(millis_to_naive_utc(1000 + 3 * (i as i64 % 2)))
                        .execute(&store.pool)
                        .await
                        .unwrap();
                }
            }
            for (i, doc_id) in doc_ids.iter().enumerate() {
                acked.extend(
                    prefixes(i)
                        .into_iter()
                        .map(|p| (doc_id.clone(), LocalSeq(p))),
                );
            }
            let rows: Vec<CommittedRow> = doc_ids
                .iter()
                .filter(|_| advance)
                .map(|doc_id| CommittedRow {
                    doc_id: doc_id.clone(),
                    prev_clock: None,
                    timestamp: millis_to_naive_utc(1000),
                })
                .collect();
            let held: Vec<&CommittedRow> = rows.iter().collect();
            let held_doc_ids = if advance { Vec::new() } else { doc_ids.clone() };
            let proof = PeerProof {
                peer: &peer,
                held_rows: &rows,
                held_doc_ids: &held_doc_ids,
                acked_seq_prefixes: &acked,
            };
            let none = HashSet::new();

            let mut tx = stores[0].pool.begin().await.unwrap();
            let batch = advance_on_tx(&mut tx, proof, Some(&scope), &held, &none)
                .await
                .unwrap();
            tx.commit().await.unwrap();

            let mut one_by_one = (BTreeMap::new(), Vec::new());
            let mut tx = stores[1].pool.begin().await.unwrap();
            for doc_id in &doc_ids {
                let doc_held: Vec<&CommittedRow> = held
                    .iter()
                    .copied()
                    .filter(|r| r.doc_id == *doc_id)
                    .collect();
                let doc_ids = if advance {
                    Vec::new()
                } else {
                    vec![doc_id.clone()]
                };
                let proof = PeerProof {
                    held_doc_ids: &doc_ids,
                    ..proof
                };
                let (clocks, behind) =
                    advance_on_tx(&mut tx, proof, Some(&scope), &doc_held, &none)
                        .await
                        .unwrap();
                one_by_one.0.extend(clocks);
                one_by_one.1.extend(behind);
            }
            tx.commit().await.unwrap();

            assert_eq!(batch, one_by_one, "{case}");
            let batch_rows = quoted_peer_clocks(&stores[0]).await;
            assert_eq!(batch_rows, quoted_peer_clocks(&stores[1]).await, "{case}");
            // Seeded ledger rows have a null `lifecycle_changed_at`, a watermark write sets it.
            let ledger = format!("'{ledger_peer}'");
            let written = batch_rows
                .iter()
                .map(|row| row.split('|').collect::<Vec<_>>())
                .filter(|cols| cols[0] == ledger && cols[7] != "NULL")
                .count();
            if let Some(expected) = watermark_rows {
                assert_eq!(written, expected, "{case}");
            }
        }
    }
}
