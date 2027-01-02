//! Durable contiguous `LocalSeq` receipt watermarks stored inside the frozen `0.27.5` `peer_clocks`
//! table (`inventory_kind = 'receipt_watermark'`).
//!
//! Each `(AccountScope, doc_id)` tracks pending local commits keyed by monotonic [`LocalSeq`].
//! Out-of-order [`CommitReceipt`]s are persisted without advancing `pushed_clock` until every
//! earlier commit in the sequence has also been durably acknowledged.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, NaiveDateTime};
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Row, Sqlite};

use super::{
    SqliteDocStorage, millis_to_naive_utc, naive_utc_to_millis,
    pushed_clock::{CommittedRow, UPSERT_PUSHED_CLOCK, read_pushed_clock},
    scope::{receipt_ledger_peer_key, scoped_peer_key},
};
use crate::{AccountScope, CommitReceipt, LocalSeq, error::StoreResult};

pub(super) const RECEIPT_WATERMARK_KIND: &str = "receipt_watermark";

/// SQLite accepts 999 bind parameters. Batch reads bind at most 2 leading parameters, batch
/// `pushed_clock` writes bind 3 parameters for each row and watermark writes bind 5.
const SQLITE_IN_CHUNK: usize = 450;
const PUSHED_UPSERT_CHUNK: usize = 300;
const WATERMARK_UPSERT_CHUNK: usize = 180;

/// Clock slot of a single persisted local commit waiting for its [`CommitReceipt`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PendingSeqSlot {
    pub prev_clock_ms: Option<i64>,
    pub timestamp_ms: i64,
}

/// Persisted contiguous `LocalSeq` receipt ledger for one `(AccountScope, doc_id)`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ContiguousSeqWatermark {
    /// Highest `LocalSeq` such that every registered local commit up to and including it has
    /// received a durable [`CommitReceipt`].
    pub contiguous_acked_seq: Option<u64>,
    /// Unsettled local commits awaiting contiguous acknowledgement.
    pub pending_commits: BTreeMap<u64, PendingSeqSlot>,
    /// Sequence numbers acknowledged out of order ahead of an earlier unacknowledged commit.
    pub out_of_order_acked_seqs: BTreeSet<u64>,
}

impl ContiguousSeqWatermark {
    /// Register a newly committed SQLite row under `seq`. If `already_acked` is true, mark `seq`
    /// acknowledged immediately before trying to advance the contiguous prefix. Returns true when
    /// the watermark changed.
    pub fn record_commit(
        &mut self,
        seq: LocalSeq,
        row: &CommittedRow,
        already_acked: bool,
    ) -> bool {
        if self
            .contiguous_acked_seq
            .is_some_and(|acked| seq.0 <= acked)
        {
            return false;
        }
        let timestamp_ms = naive_utc_to_millis(row.timestamp);
        let mut inserted = false;
        let slot = self.pending_commits.entry(seq.0).or_insert_with(|| {
            inserted = true;
            PendingSeqSlot {
                prev_clock_ms: row.prev_clock.map(naive_utc_to_millis),
                timestamp_ms,
            }
        });
        if slot.timestamp_ms != timestamp_ms {
            return inserted;
        }
        (already_acked && self.out_of_order_acked_seqs.insert(seq.0)) || inserted
    }

    /// Record an incoming durable [`CommitReceipt`] sequence number.
    pub fn mark_receipt(&mut self, seq: LocalSeq) -> bool {
        if self
            .contiguous_acked_seq
            .is_some_and(|acked| seq.0 <= acked)
        {
            return false;
        }
        if !self.pending_commits.contains_key(&seq.0) {
            return false;
        }
        self.out_of_order_acked_seqs.insert(seq.0);
        true
    }

    /// Advance the contiguous prefix along acknowledged commits starting from the current
    /// persisted `pushed_clock`. Stops at the first missing sequence number or clock gap.
    pub fn drain_contiguous_advance(
        &mut self,
        current_pushed: Option<NaiveDateTime>,
    ) -> Option<NaiveDateTime> {
        self.drain_contiguous_advance_with_prefix(current_pushed, None)
    }

    /// Advance the contiguous prefix along acknowledged commits, optionally honoring a contiguous
    /// `acked_prefix` already proven by `DocSyncCoordinator` (which covers non-SQLite reconcile
    /// pushes that never wrote a row into `pending_commits`).
    pub fn drain_contiguous_advance_with_prefix(
        &mut self,
        current_pushed: Option<NaiveDateTime>,
        acked_prefix: Option<u64>,
    ) -> Option<NaiveDateTime> {
        self.drain_tracked(current_pushed, acked_prefix).0
    }

    /// [`Self::drain_contiguous_advance_with_prefix`] that also returns true when the watermark
    /// changed. Slots never change in place and `contiguous_acked_seq` only grows, so each set
    /// insert or remove and each `contiguous_acked_seq` change is a change of the watermark.
    fn drain_tracked(
        &mut self,
        current_pushed: Option<NaiveDateTime>,
        acked_prefix: Option<u64>,
    ) -> (Option<NaiveDateTime>, bool) {
        let mut pushed = current_pushed;
        let mut advanced = None;
        let acked_before = self.contiguous_acked_seq;
        let mut changed = false;

        // Preserve proof that any pending slot already covered by `pushed_clock` (for example via
        // deferred content checks) is acknowledged, without advancing `contiguous_acked_seq` past
        // an unregistered sequence hole.
        if let Some(clock) = pushed {
            for (&seq, slot) in &self.pending_commits {
                if millis_to_naive_utc(slot.timestamp_ms) <= clock {
                    changed |= self.out_of_order_acked_seqs.insert(seq);
                }
            }
        }

        while let Some((&next_seq, &slot)) = self.pending_commits.first_key_value() {
            if self
                .contiguous_acked_seq
                .is_some_and(|acked| next_seq <= acked)
            {
                self.pending_commits.remove(&next_seq);
                self.out_of_order_acked_seqs.remove(&next_seq);
                changed = true;
                continue;
            }
            let expected_next = self.contiguous_acked_seq.unwrap_or(0).saturating_add(1);
            if next_seq != expected_next
                && acked_prefix.is_none_or(|prefix| next_seq.saturating_sub(1) > prefix)
            {
                break;
            }
            if !self.out_of_order_acked_seqs.contains(&next_seq) {
                break;
            }
            let slot_ts = millis_to_naive_utc(slot.timestamp_ms);
            let already_covered = pushed.is_some_and(|clock| slot_ts <= clock);
            if !already_covered {
                let slot_prev = slot.prev_clock_ms.map(millis_to_naive_utc);
                let has_unproven_intervening_row = match (slot_prev, pushed) {
                    (Some(prev), Some(p)) if prev > p => !self.prev_clock_covered_by_acked_pending(
                        naive_utc_to_millis(prev),
                        Some(naive_utc_to_millis(p)),
                    ),
                    (Some(prev), None) => {
                        !self.prev_clock_covered_by_acked_pending(naive_utc_to_millis(prev), None)
                    }
                    _ => false,
                };
                if has_unproven_intervening_row {
                    break;
                }
            }
            self.pending_commits.remove(&next_seq);
            self.out_of_order_acked_seqs.remove(&next_seq);
            self.contiguous_acked_seq = Some(next_seq);
            changed = true;
            let next_pushed = pushed.map_or(slot_ts, |p| p.max(slot_ts));
            if pushed.is_none_or(|p| next_pushed > p) {
                pushed = Some(next_pushed);
                advanced = Some(next_pushed);
            }
        }

        if let Some(prefix) = acked_prefix
            && self
                .pending_commits
                .first_key_value()
                .is_none_or(|(&seq, _)| seq > prefix)
        {
            self.contiguous_acked_seq = self.contiguous_acked_seq.max(Some(prefix));
        }

        // Prune stale out-of-order entries already covered by the contiguous watermark.
        if let Some(acked) = self.contiguous_acked_seq {
            let len = self.out_of_order_acked_seqs.len();
            self.out_of_order_acked_seqs.retain(|&seq| seq > acked);
            changed |= self.out_of_order_acked_seqs.len() != len;
        }
        (
            advanced,
            changed || self.contiguous_acked_seq != acked_before,
        )
    }

    /// Returns true if every SQLite clock slot between `pushed_ms` and `slot_prev_ms` belongs to
    /// an already-acknowledged pending commit in this watermark (for example when a higher seq
    /// persisted to SQLite before a lower seq was registered), rather than an unproven foreign row.
    fn prev_clock_covered_by_acked_pending(
        &self,
        mut cursor_ms: i64,
        pushed_ms: Option<i64>,
    ) -> bool {
        let mut steps = 0usize;
        while pushed_ms.is_none_or(|p| cursor_ms > p) {
            steps += 1;
            if steps > self.pending_commits.len() {
                return false;
            }
            let Some((_, covering)) = self.pending_commits.iter().find(|(seq, s)| {
                s.timestamp_ms == cursor_ms && self.out_of_order_acked_seqs.contains(seq)
            }) else {
                return false;
            };
            match covering.prev_clock_ms {
                Some(prev) => cursor_ms = prev,
                None => return true,
            }
        }
        true
    }
}

/// Result of atomically applying a batch of [`CommitReceipt`]s to SQLite.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReceiptAdvanceOutcome {
    /// New `pushed_clock` persisted for each document whose contiguous prefix advanced.
    pub advanced_pushed_clocks: BTreeMap<String, NaiveDateTime>,
    /// Persisted `pushed_clock` for each document with an accepted receipt.
    pub covered_pushed_clocks: BTreeMap<String, NaiveDateTime>,
    /// Latest contiguous acknowledged `LocalSeq` for each touched document.
    pub contiguous_acked_seqs: BTreeMap<String, LocalSeq>,
    /// Sequences with receipts that SQLite accepted, including verified replays.
    pub accepted_receipt_seqs: BTreeMap<String, BTreeSet<LocalSeq>>,
    /// Number of receipts ignored because they belonged to another account/workspace or did not
    /// match a pending registered local commit or a verified replay.
    pub ignored_receipts: usize,
}

async fn read_watermark_on_tx(
    conn: &mut sqlx::SqliteConnection,
    ledger_peer: &str,
    doc_id: &str,
) -> StoreResult<ContiguousSeqWatermark> {
    let encoded: Option<Option<String>> = sqlx::query_scalar(
        "SELECT lifecycle FROM peer_clocks \
         WHERE peer = $1 AND doc_id = $2 AND inventory_kind = $3",
    )
    .bind(ledger_peer)
    .bind(doc_id)
    .bind(RECEIPT_WATERMARK_KIND)
    .fetch_optional(&mut *conn)
    .await?;
    decode_watermark(encoded.flatten())
}

fn decode_watermark(encoded: Option<String>) -> StoreResult<ContiguousSeqWatermark> {
    Ok(encoded.map_or(Ok(Default::default()), |json| serde_json::from_str(&json))?)
}

/// Read the receipt watermark rows of `doc_ids` under `ledger_peer`, one query per chunk.
async fn read_lifecycles(
    conn: &mut sqlx::SqliteConnection,
    ledger_peer: &str,
    doc_ids: &[&str],
) -> StoreResult<HashMap<String, Option<String>>> {
    let mut lifecycles = HashMap::with_capacity(doc_ids.len());
    for chunk in doc_ids.chunks(SQLITE_IN_CHUNK) {
        let mut qb =
            QueryBuilder::<Sqlite>::new("SELECT doc_id, lifecycle FROM peer_clocks WHERE peer = ");
        qb.push_bind(ledger_peer);
        qb.push(" AND inventory_kind = ");
        qb.push_bind(RECEIPT_WATERMARK_KIND);
        push_doc_ids(&mut qb, chunk);
        for row in qb.build().fetch_all(&mut *conn).await? {
            lifecycles.insert(row.try_get(0)?, row.try_get(1)?);
        }
    }
    Ok(lifecycles)
}

async fn write_watermark_on_tx(
    conn: &mut sqlx::SqliteConnection,
    ledger_peer: &str,
    doc_id: &str,
    watermark: &ContiguousSeqWatermark,
) -> StoreResult<()> {
    let encoded = serde_json::to_string(watermark)?;
    let acked_i64 = watermark
        .contiguous_acked_seq
        .and_then(|seq| i64::try_from(seq).ok());
    sqlx::query(
        "INSERT INTO peer_clocks \
           (peer, doc_id, inventory_kind, lifecycle, lifecycle_changed_at, cache_token) \
         VALUES ($1, $2, $3, $4, $5, 1) \
         ON CONFLICT(peer, doc_id) DO UPDATE SET \
           inventory_kind = excluded.inventory_kind, \
           lifecycle = excluded.lifecycle, \
           lifecycle_changed_at = excluded.lifecycle_changed_at, \
           cache_token = MAX(peer_clocks.cache_token, 1)",
    )
    .bind(ledger_peer)
    .bind(doc_id)
    .bind(RECEIPT_WATERMARK_KIND)
    .bind(encoded)
    .bind(acked_i64)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The frozen schema stores a missing `pushed_clock` as integer `0`, which reads as the epoch.
fn non_epoch_pushed(clock: Option<NaiveDateTime>) -> Option<NaiveDateTime> {
    clock.filter(|ts| *ts != DateTime::UNIX_EPOCH.naive_utc())
}

fn push_doc_ids(qb: &mut QueryBuilder<Sqlite>, doc_ids: &[&str]) {
    qb.push(" AND doc_id IN (");
    let mut list = qb.separated(", ");
    for &doc_id in doc_ids {
        list.push_bind(doc_id);
    }
    list.push_unseparated(")");
}

type DocState = (ContiguousSeqWatermark, Option<NaiveDateTime>);
type DocStates = std::iter::Chain<std::option::IntoIter<DocState>, std::vec::IntoIter<DocState>>;

/// Read the receipt watermark and the `pushed_clock` of each document in `doc_ids`, in order.
/// One document uses static statements, more documents use one query per chunk and table.
async fn read_doc_states<'d>(
    conn: &mut sqlx::SqliteConnection,
    peer: &str,
    ledger_peer: &str,
    mut doc_ids: impl ExactSizeIterator<Item = &'d str>,
) -> StoreResult<DocStates> {
    if doc_ids.len() == 1
        && let Some(doc_id) = doc_ids.next()
    {
        let watermark = read_watermark_on_tx(conn, ledger_peer, doc_id).await?;
        let pushed = read_pushed_clock(conn, peer, doc_id).await?;
        return Ok(Some((watermark, pushed)).into_iter().chain(Vec::new()));
    }
    let doc_ids: Vec<&str> = doc_ids.collect();
    let mut lifecycles = read_lifecycles(conn, ledger_peer, &doc_ids).await?;
    let mut pushed: HashMap<String, Option<NaiveDateTime>> = HashMap::with_capacity(doc_ids.len());
    for chunk in doc_ids.chunks(SQLITE_IN_CHUNK) {
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT doc_id, pushed_clock FROM peer_clocks WHERE peer = ",
        );
        qb.push_bind(peer);
        push_doc_ids(&mut qb, chunk);
        for row in qb.build().fetch_all(&mut *conn).await? {
            pushed.insert(
                row.try_get(0)?,
                non_epoch_pushed(super::decode_opt_sqlite_timestamp(&row, 1)?),
            );
        }
    }
    let states = doc_ids
        .iter()
        .map(|&doc_id| {
            let watermark = decode_watermark(lifecycles.remove(doc_id).flatten())?;
            Ok((watermark, pushed.remove(doc_id).flatten()))
        })
        .collect::<StoreResult<Vec<_>>>()?;
    Ok(None.into_iter().chain(states))
}

/// Write new `pushed_clock` values under `peer` and changed watermarks under `ledger_peer`.
/// A chunk of one row uses a static statement.
async fn write_doc_states<S: AsRef<str>>(
    conn: &mut sqlx::SqliteConnection,
    peer: &str,
    ledger_peer: &str,
    pushed: &[(S, NaiveDateTime)],
    watermarks: &[(S, ContiguousSeqWatermark)],
) -> StoreResult<()> {
    for chunk in pushed.chunks(PUSHED_UPSERT_CHUNK) {
        if let [(doc_id, clock)] = chunk {
            sqlx::query(UPSERT_PUSHED_CLOCK)
                .bind(peer)
                .bind(doc_id.as_ref())
                .bind(*clock)
                .execute(&mut *conn)
                .await?;
            continue;
        }
        let mut qb =
            QueryBuilder::<Sqlite>::new("INSERT INTO peer_clocks (peer, doc_id, pushed_clock) ");
        qb.push_values(chunk, |mut b, (doc_id, clock)| {
            b.push_bind(peer)
                .push_bind(doc_id.as_ref())
                .push_bind(*clock);
        });
        qb.push(" ON CONFLICT(peer, doc_id) DO UPDATE SET pushed_clock = excluded.pushed_clock");
        qb.build().execute(&mut *conn).await?;
    }
    for chunk in watermarks.chunks(WATERMARK_UPSERT_CHUNK) {
        if let [(doc_id, watermark)] = chunk {
            write_watermark_on_tx(conn, ledger_peer, doc_id.as_ref(), watermark).await?;
            continue;
        }
        let encoded = chunk
            .iter()
            .map(|(_, watermark)| serde_json::to_string(watermark))
            .collect::<Result<Vec<_>, _>>()?;
        let mut qb = QueryBuilder::<Sqlite>::new(
            "INSERT INTO peer_clocks \
               (peer, doc_id, inventory_kind, lifecycle, lifecycle_changed_at, cache_token) ",
        );
        qb.push_values(
            chunk.iter().zip(&encoded),
            |mut b, ((doc_id, watermark), json)| {
                let acked_i64 = watermark
                    .contiguous_acked_seq
                    .and_then(|seq| i64::try_from(seq).ok());
                b.push_bind(ledger_peer)
                    .push_bind(doc_id.as_ref())
                    .push_bind(RECEIPT_WATERMARK_KIND)
                    .push_bind(json.as_str())
                    .push_bind(acked_i64)
                    .push("1");
            },
        );
        qb.push(
            " ON CONFLICT(peer, doc_id) DO UPDATE SET \
               inventory_kind = excluded.inventory_kind, \
               lifecycle = excluded.lifecycle, \
               lifecycle_changed_at = excluded.lifecycle_changed_at, \
               cache_token = MAX(peer_clocks.cache_token, 1)",
        );
        qb.build().execute(&mut *conn).await?;
    }
    Ok(())
}

/// Record newly written local commits with `LocalSeq` and apply newly acknowledged contiguous
/// `LocalSeq` prefixes inside the active flush transaction, advancing `pushed_clock` and updating
/// `ContiguousSeqWatermark` atomically as a single source of truth.
pub(super) async fn record_local_commits_on_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    scope: &AccountScope,
    entries: &[(&CommittedRow, LocalSeq, bool)],
    acked_prefixes: &[(String, LocalSeq)],
) -> StoreResult<BTreeMap<String, NaiveDateTime>> {
    if entries.is_empty() && acked_prefixes.is_empty() {
        return Ok(BTreeMap::new());
    }
    let peer = scoped_peer_key(scope);
    let ledger_peer = receipt_ledger_peer_key(scope);
    let mut by_doc: BTreeMap<&str, (Vec<(&CommittedRow, LocalSeq, bool)>, Option<u64>)> =
        BTreeMap::new();
    for &(row, seq, already_acked) in entries {
        by_doc
            .entry(row.doc_id.as_str())
            .or_default()
            .0
            .push((row, seq, already_acked));
    }
    for (doc_id, prefix) in acked_prefixes {
        let slot = by_doc.entry(doc_id.as_str()).or_default();
        slot.1 = Some(slot.1.map_or(prefix.0, |prev| prev.max(prefix.0)));
    }

    let single = by_doc.len() == 1;
    let states = read_doc_states(tx, &peer, &ledger_peer, by_doc.keys().copied()).await?;
    let mut advanced = BTreeMap::new();
    let (mut pushed_rows, mut watermark_rows) = (Vec::new(), Vec::new());
    for ((doc_id, (rows, acked_prefix)), (mut watermark, current_pushed)) in
        by_doc.into_iter().zip(states)
    {
        let mut changed = false;
        for (row, seq, already_acked) in rows {
            changed |= watermark.record_commit(seq, row, already_acked);
        }
        let (new_pushed, drained) = watermark.drain_tracked(current_pushed, acked_prefix);
        if let Some(clock) = new_pushed {
            advanced.insert(doc_id.to_string(), clock);
        }
        let pushed_row = new_pushed.map(|clock| (doc_id, clock));
        let watermark_row = (changed || drained).then_some((doc_id, watermark));
        if single {
            write_doc_states(
                tx,
                &peer,
                &ledger_peer,
                pushed_row.as_slice(),
                watermark_row.as_slice(),
            )
            .await?;
        } else {
            pushed_rows.extend(pushed_row);
            watermark_rows.extend(watermark_row);
        }
    }
    write_doc_states(tx, &peer, &ledger_peer, &pushed_rows, &watermark_rows).await?;
    Ok(advanced)
}

/// Reconcile a persisted [`ContiguousSeqWatermark`] after `pushed_clock` advanced via a deferred
/// content check, draining any pending slots now covered by `pushed_clock` and unblocking
/// subsequent out-of-order receipts.
pub(super) async fn reconcile_watermark_with_pushed_on_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    scope: &AccountScope,
    doc_id: &str,
    pushed: NaiveDateTime,
    acked_prefix: Option<LocalSeq>,
) -> StoreResult<Option<NaiveDateTime>> {
    let ledger_peer = receipt_ledger_peer_key(scope);
    let mut watermark = read_watermark_on_tx(tx, &ledger_peer, doc_id).await?;
    if acked_prefix.is_none()
        && watermark.pending_commits.is_empty()
        && watermark.out_of_order_acked_seqs.is_empty()
    {
        return Ok(None);
    }
    let (further, changed) = watermark.drain_tracked(Some(pushed), acked_prefix.map(|seq| seq.0));
    if let Some(newer) = further {
        let peer = scoped_peer_key(scope);
        sqlx::query(UPSERT_PUSHED_CLOCK)
            .bind(&peer)
            .bind(doc_id)
            .bind(newer)
            .execute(&mut **tx)
            .await?;
    }
    if changed {
        write_watermark_on_tx(tx, &ledger_peer, doc_id, &watermark).await?;
    }
    Ok(further)
}

/// [`reconcile_watermark_with_pushed_on_tx`] for many documents with batched reads and writes.
/// Returns each document whose `pushed_clock` advanced further, in `upserts` order.
pub(super) async fn reconcile_watermarks_with_pushed_on_tx<'d>(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    scope: &AccountScope,
    upserts: &[(&'d str, NaiveDateTime)],
    acked_seq_prefixes: &[(String, LocalSeq)],
) -> StoreResult<Vec<(&'d str, NaiveDateTime)>> {
    let mut acked: HashMap<&str, u64> = HashMap::new();
    for (doc_id, seq) in acked_seq_prefixes {
        let prefix = acked.entry(doc_id.as_str()).or_insert(seq.0);
        *prefix = (*prefix).max(seq.0);
    }
    let ledger_peer = receipt_ledger_peer_key(scope);
    let doc_ids: Vec<&str> = upserts.iter().map(|&(doc_id, _)| doc_id).collect();
    let mut lifecycles = read_lifecycles(tx, &ledger_peer, &doc_ids).await?;
    let (mut further, mut watermarks) = (Vec::new(), Vec::new());
    for &(doc_id, pushed) in upserts {
        let acked_prefix = acked.get(doc_id).copied();
        let mut watermark = decode_watermark(lifecycles.remove(doc_id).flatten())?;
        if acked_prefix.is_none()
            && watermark.pending_commits.is_empty()
            && watermark.out_of_order_acked_seqs.is_empty()
        {
            continue;
        }
        let (newer, changed) = watermark.drain_tracked(Some(pushed), acked_prefix);
        further.extend(newer.map(|clock| (doc_id, clock)));
        if changed {
            watermarks.push((doc_id, watermark));
        }
    }
    if !further.is_empty() || !watermarks.is_empty() {
        let peer = scoped_peer_key(scope);
        write_doc_states(tx, &peer, &ledger_peer, &further, &watermarks).await?;
    }
    Ok(further)
}

impl SqliteDocStorage {
    /// Batch-read all persisted [`ContiguousSeqWatermark`] rows for `scope` in a single query.
    pub async fn list_contiguous_seq_watermarks(
        &self,
        scope: &AccountScope,
    ) -> StoreResult<BTreeMap<String, ContiguousSeqWatermark>> {
        let ledger_peer = receipt_ledger_peer_key(scope);
        let rows = sqlx::query(
            "SELECT doc_id, lifecycle FROM peer_clocks \
             WHERE peer = $1 AND inventory_kind = $2",
        )
        .bind(&ledger_peer)
        .bind(RECEIPT_WATERMARK_KIND)
        .fetch_all(&self.pool)
        .await?;
        let mut out = BTreeMap::new();
        for row in rows {
            let doc_id: String = row.try_get("doc_id")?;
            let encoded: Option<String> = row.try_get("lifecycle")?;
            if let Some(json) = encoded {
                out.insert(doc_id, serde_json::from_str(&json)?);
            }
        }
        Ok(out)
    }

    /// Read the persisted contiguous `LocalSeq` receipt watermark for `(scope, doc_id)`.
    pub async fn get_contiguous_seq_watermark(
        &self,
        scope: &AccountScope,
        doc_id: &str,
    ) -> StoreResult<Option<ContiguousSeqWatermark>> {
        let ledger_peer = receipt_ledger_peer_key(scope);
        let row = sqlx::query(
            "SELECT lifecycle FROM peer_clocks \
             WHERE peer = $1 AND doc_id = $2 AND inventory_kind = $3",
        )
        .bind(&ledger_peer)
        .bind(doc_id)
        .bind(RECEIPT_WATERMARK_KIND)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let encoded: Option<String> = row.try_get("lifecycle")?;
        encoded
            .map(|json| serde_json::from_str(&json).map_err(Into::into))
            .transpose()
    }

    /// Atomically apply durable [`CommitReceipt`]s for `(scope, workspace_id)` inside a single
    /// `BEGIN IMMEDIATE` transaction.
    ///
    /// Receipts belonging to a different [`AccountScope`] or workspace are strictly ignored.
    /// Out-of-order receipts are persisted without advancing `pushed_clock` until every earlier
    /// commit in the document's sequence is also acknowledged.
    pub async fn apply_commit_receipts_atomic(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
        receipts: &[CommitReceipt],
    ) -> StoreResult<ReceiptAdvanceOutcome> {
        self.apply_receipt_slots(
            scope,
            workspace_id,
            receipts.iter().map(|receipt| (receipt, None)),
        )
        .await
    }

    /// Confirm receipts against the SQLite clock of the row written by the sending session.
    pub async fn apply_verified_commit_receipts_atomic<'a>(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
        receipts: impl IntoIterator<Item = (&'a CommitReceipt, i64)>,
    ) -> StoreResult<ReceiptAdvanceOutcome> {
        self.apply_receipt_slots(
            scope,
            workspace_id,
            receipts
                .into_iter()
                .map(|(receipt, ts)| (receipt, Some(ts))),
        )
        .await
    }

    async fn apply_receipt_slots<'a>(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
        receipts: impl IntoIterator<Item = (&'a CommitReceipt, Option<i64>)>,
    ) -> StoreResult<ReceiptAdvanceOutcome> {
        let mut outcome = ReceiptAdvanceOutcome::default();
        let mut by_doc: BTreeMap<String, Vec<(LocalSeq, Option<i64>)>> = BTreeMap::new();
        for (receipt, expected_ts) in receipts {
            let Some(doc_id) = receipt.address.workspace_storage_key(scope, workspace_id) else {
                outcome.ignored_receipts += 1;
                continue;
            };
            by_doc
                .entry(doc_id)
                .or_default()
                .push((receipt.seq, expected_ts));
        }
        if by_doc.is_empty() {
            return Ok(outcome);
        }

        let peer = scoped_peer_key(scope);
        let ledger_peer = receipt_ledger_peer_key(scope);
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let single = by_doc.len() == 1;
        let doc_ids = by_doc.keys().map(String::as_str);
        let states = read_doc_states(&mut tx, &peer, &ledger_peer, doc_ids).await?;
        let (mut pushed_rows, mut watermark_rows) = (Vec::new(), Vec::new());
        for ((doc_id, seqs), (mut watermark, mut pushed)) in by_doc.into_iter().zip(states) {
            let mut accepted = BTreeSet::new();
            let mut marked = false;
            for (seq, expected_ts) in seqs {
                let slot = watermark.pending_commits.get(&seq.0).copied();
                let matches_slot =
                    expected_ts.is_none_or(|ts| slot.is_some_and(|slot| slot.timestamp_ms == ts));
                if matches_slot && watermark.mark_receipt(seq) {
                    marked = true;
                    accepted.insert(seq);
                } else if slot.is_none()
                    && watermark
                        .contiguous_acked_seq
                        .is_some_and(|acked| seq.0 <= acked)
                    && expected_ts
                        .zip(pushed)
                        .is_some_and(|(ts, pushed)| ts <= naive_utc_to_millis(pushed))
                {
                    accepted.insert(seq);
                } else {
                    outcome.ignored_receipts += 1;
                }
            }
            if accepted.is_empty() {
                continue;
            }
            let new_pushed = if marked {
                watermark.drain_contiguous_advance(pushed)
            } else {
                None
            };
            if let Some(clock) = new_pushed {
                pushed = Some(clock);
                outcome.advanced_pushed_clocks.insert(doc_id.clone(), clock);
            }
            if let Some(acked) = watermark.contiguous_acked_seq {
                outcome
                    .contiguous_acked_seqs
                    .insert(doc_id.clone(), LocalSeq(acked));
            }
            if let Some(clock) = pushed {
                outcome.covered_pushed_clocks.insert(doc_id.clone(), clock);
            }
            let watermark = marked.then_some(watermark);
            if single {
                let pushed_row = new_pushed.map(|clock| (doc_id.as_str(), clock));
                let watermark_row = watermark.map(|watermark| (doc_id.as_str(), watermark));
                write_doc_states(
                    &mut tx,
                    &peer,
                    &ledger_peer,
                    pushed_row.as_slice(),
                    watermark_row.as_slice(),
                )
                .await?;
            } else {
                pushed_rows.extend(new_pushed.map(|clock| (doc_id.clone(), clock)));
                watermark_rows.extend(watermark.map(|watermark| (doc_id.clone(), watermark)));
            }
            outcome.accepted_receipt_seqs.insert(doc_id, accepted);
        }
        write_doc_states(&mut tx, &peer, &ledger_peer, &pushed_rows, &watermark_rows).await?;
        tx.commit().await?;
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CanonicalOrigin, DocAddress, DocRoute, WorkspaceResource};

    const WORKSPACE: &str = "ws-batch";

    fn ms(value: i64) -> NaiveDateTime {
        millis_to_naive_utc(value)
    }

    fn scope(user: &str) -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: user.into(),
        }
    }

    fn receipt(scope: &AccountScope, doc_id: &str, seq: u64) -> CommitReceipt {
        CommitReceipt {
            address: DocAddress {
                scope: scope.clone(),
                route: DocRoute::Workspace {
                    id: WORKSPACE.into(),
                    resource: WorkspaceResource::Page(doc_id.into()),
                },
            },
            seq: LocalSeq(seq),
        }
    }

    /// Per-document reference with one read, one compare and one write for each document.
    async fn reference_record_local_commits(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        scope: &AccountScope,
        entries: &[(&CommittedRow, LocalSeq, bool)],
        acked_prefixes: &[(String, LocalSeq)],
    ) -> StoreResult<BTreeMap<String, NaiveDateTime>> {
        let peer = scoped_peer_key(scope);
        let ledger_peer = receipt_ledger_peer_key(scope);
        let mut by_doc: BTreeMap<&str, (Vec<(&CommittedRow, LocalSeq, bool)>, Option<u64>)> =
            BTreeMap::new();
        for &(row, seq, already_acked) in entries {
            let slot = by_doc.entry(row.doc_id.as_str()).or_default();
            slot.0.push((row, seq, already_acked));
        }
        for (doc_id, prefix) in acked_prefixes {
            let slot = by_doc.entry(doc_id.as_str()).or_default();
            slot.1 = Some(slot.1.map_or(prefix.0, |prev| prev.max(prefix.0)));
        }
        let mut advanced = BTreeMap::new();
        for (doc_id, (rows, acked_prefix)) in by_doc {
            let mut watermark = read_watermark_on_tx(tx, &ledger_peer, doc_id).await?;
            let before = watermark.clone();
            for (row, seq, already_acked) in rows {
                watermark.record_commit(seq, row, already_acked);
            }
            let current_pushed = read_pushed_clock(tx, &peer, doc_id).await?;
            if let Some(new_pushed) =
                watermark.drain_contiguous_advance_with_prefix(current_pushed, acked_prefix)
            {
                sqlx::query(UPSERT_PUSHED_CLOCK)
                    .bind(&peer)
                    .bind(doc_id)
                    .bind(new_pushed)
                    .execute(&mut **tx)
                    .await?;
                advanced.insert(doc_id.to_string(), new_pushed);
            }
            if watermark != before {
                write_watermark_on_tx(tx, &ledger_peer, doc_id, &watermark).await?;
            }
        }
        Ok(advanced)
    }

    /// Per-document reference of [`SqliteDocStorage::apply_receipt_slots`].
    async fn reference_apply_receipt_slots(
        storage: &SqliteDocStorage,
        scope: &AccountScope,
        receipts: &[(&CommitReceipt, Option<i64>)],
    ) -> StoreResult<ReceiptAdvanceOutcome> {
        let mut outcome = ReceiptAdvanceOutcome::default();
        let mut by_doc: BTreeMap<String, Vec<(LocalSeq, Option<i64>)>> = BTreeMap::new();
        for &(receipt, expected_ts) in receipts {
            let Some(doc_id) = receipt.address.workspace_storage_key(scope, WORKSPACE) else {
                outcome.ignored_receipts += 1;
                continue;
            };
            by_doc
                .entry(doc_id)
                .or_default()
                .push((receipt.seq, expected_ts));
        }
        if by_doc.is_empty() {
            return Ok(outcome);
        }
        let peer = scoped_peer_key(scope);
        let ledger_peer = receipt_ledger_peer_key(scope);
        let mut tx = storage.pool.begin_with("BEGIN IMMEDIATE").await?;
        for (doc_id, seqs) in by_doc {
            let mut watermark = read_watermark_on_tx(&mut tx, &ledger_peer, &doc_id).await?;
            let mut pushed = read_pushed_clock(&mut tx, &peer, &doc_id).await?;
            let mut accepted = BTreeSet::new();
            let mut marked = false;
            for (seq, expected_ts) in seqs {
                let slot = watermark.pending_commits.get(&seq.0).copied();
                let matches_slot =
                    expected_ts.is_none_or(|ts| slot.is_some_and(|slot| slot.timestamp_ms == ts));
                if matches_slot && watermark.mark_receipt(seq) {
                    marked = true;
                    accepted.insert(seq);
                } else if slot.is_none()
                    && watermark
                        .contiguous_acked_seq
                        .is_some_and(|acked| seq.0 <= acked)
                    && expected_ts
                        .zip(pushed)
                        .is_some_and(|(ts, pushed)| ts <= naive_utc_to_millis(pushed))
                {
                    accepted.insert(seq);
                } else {
                    outcome.ignored_receipts += 1;
                }
            }
            if accepted.is_empty() {
                continue;
            }
            if marked {
                if let Some(new_pushed) = watermark.drain_contiguous_advance(pushed) {
                    sqlx::query(UPSERT_PUSHED_CLOCK)
                        .bind(&peer)
                        .bind(&doc_id)
                        .bind(new_pushed)
                        .execute(&mut *tx)
                        .await?;
                    pushed = Some(new_pushed);
                    outcome
                        .advanced_pushed_clocks
                        .insert(doc_id.clone(), new_pushed);
                }
                write_watermark_on_tx(&mut tx, &ledger_peer, &doc_id, &watermark).await?;
            }
            if let Some(acked) = watermark.contiguous_acked_seq {
                outcome
                    .contiguous_acked_seqs
                    .insert(doc_id.clone(), LocalSeq(acked));
            }
            if let Some(clock) = pushed {
                outcome.covered_pushed_clocks.insert(doc_id.clone(), clock);
            }
            outcome.accepted_receipt_seqs.insert(doc_id, accepted);
        }
        tx.commit().await?;
        Ok(outcome)
    }

    /// Every column of every `peer_clocks` row, quoted by SQLite.
    async fn peer_clock_rows(storage: &SqliteDocStorage) -> Vec<String> {
        sqlx::query(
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
        .into_iter()
        .map(|row| row.get(0))
        .collect()
    }

    fn doc_id(index: usize) -> String {
        format!("doc-{index:04}")
    }

    /// Stored states that cycle through: no rows, an epoch `pushed_clock` with a pending ledger,
    /// a covered slot with a high `cache_token`, a foreign `inventory_kind`, and a null ledger.
    async fn seed(storage: &SqliteDocStorage, scope: &AccountScope, docs: usize) {
        let peer = scoped_peer_key(scope);
        let ledger_peer = receipt_ledger_peer_key(scope);
        let slot = |prev: Option<i64>, ts: i64| PendingSeqSlot {
            prev_clock_ms: prev,
            timestamp_ms: ts,
        };
        for index in 0..docs {
            let doc_id = doc_id(index);
            let (pushed, kind, lifecycle, cache_token): (i64, _, Option<String>, i64) =
                match index % 5 {
                    0 => continue,
                    1 => {
                        let watermark = ContiguousSeqWatermark {
                            contiguous_acked_seq: Some(1),
                            pending_commits: BTreeMap::from([
                                (2, slot(None, 1002)),
                                (4, slot(Some(1003), 1004)),
                            ]),
                            out_of_order_acked_seqs: BTreeSet::new(),
                        };
                        (
                            0,
                            RECEIPT_WATERMARK_KIND,
                            serde_json::to_string(&watermark).ok(),
                            0,
                        )
                    }
                    2 => {
                        let watermark = ContiguousSeqWatermark {
                            contiguous_acked_seq: Some(2),
                            pending_commits: BTreeMap::from([
                                (3, slot(Some(1002), 1003)),
                                (9, slot(None, 400)),
                            ]),
                            out_of_order_acked_seqs: BTreeSet::from([5]),
                        };
                        (
                            500,
                            RECEIPT_WATERMARK_KIND,
                            serde_json::to_string(&watermark).ok(),
                            7,
                        )
                    }
                    3 => (1002, "doc", Some("live".into()), 3),
                    _ => (1001, RECEIPT_WATERMARK_KIND, None, 1),
                };
            let pushed_value = if pushed == 0 {
                sqlx::query(
                    "INSERT INTO peer_clocks (peer, doc_id, cache_token) VALUES ($1, $2, $3)",
                )
                .bind(&peer)
                .bind(&doc_id)
                .bind(cache_token)
                .execute(&storage.pool)
                .await
                .map(|_| ())
            } else {
                sqlx::query(
                    "INSERT INTO peer_clocks (peer, doc_id, pushed_clock, cache_token) \
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(&peer)
                .bind(&doc_id)
                .bind(ms(pushed))
                .bind(cache_token)
                .execute(&storage.pool)
                .await
                .map(|_| ())
            };
            pushed_value.unwrap();
            sqlx::query(
                "INSERT INTO peer_clocks \
                   (peer, doc_id, inventory_kind, lifecycle, cache_token) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(&ledger_peer)
            .bind(&doc_id)
            .bind(kind)
            .bind(lifecycle)
            .bind(cache_token)
            .execute(&storage.pool)
            .await
            .unwrap();
        }
    }

    /// Rows for seq 1 to 4 of each document, and a second row for seq 2 at another time that
    /// the first row of seq 2 must win against.
    fn commit_rows(docs: usize) -> Vec<(CommittedRow, LocalSeq, bool)> {
        let mut rows = Vec::new();
        for index in 0..docs {
            for seq in 1..=4_i64 {
                rows.push((
                    CommittedRow {
                        doc_id: doc_id(index),
                        prev_clock: (seq > 1).then(|| ms(1000 + seq - 1)),
                        timestamp: ms(1000 + seq),
                    },
                    LocalSeq(seq as u64),
                    (seq as usize + index).is_multiple_of(3),
                ));
            }
            rows.push((
                CommittedRow {
                    doc_id: doc_id(index),
                    prev_clock: Some(ms(1001)),
                    timestamp: ms(2000),
                },
                LocalSeq(2),
                true,
            ));
        }
        rows
    }

    fn acked_prefixes(docs: usize) -> Vec<(String, LocalSeq)> {
        let mut prefixes = Vec::new();
        for index in (0..docs).filter(|index| index.is_multiple_of(4)) {
            prefixes.push((doc_id(index), LocalSeq(1)));
            prefixes.push((doc_id(index), LocalSeq((index % 3) as u64)));
        }
        for index in (0..docs).filter(|index| index % 6 == 1) {
            prefixes.push((format!("prefix-only-{index:04}"), LocalSeq(3)));
        }
        prefixes
    }

    /// Plain receipts with a repeated seq and unknown seqs, verified receipts with a matching,
    /// a replayed and a mismatched clock, and a receipt of another account.
    fn receipt_batches(
        alice: &AccountScope,
        bob: &AccountScope,
        docs: usize,
    ) -> [Vec<(CommitReceipt, Option<i64>)>; 2] {
        let mut plain = Vec::new();
        let mut verified = Vec::new();
        for index in 0..docs {
            let doc_id = doc_id(index);
            for seq in [3, 1, 3, 7] {
                plain.push((receipt(alice, &doc_id, seq), None));
            }
            plain.push((receipt(bob, &doc_id, 1), None));
            for (seq, ts) in [(4, 1004), (2, 1002), (4, 999), (2, 1)] {
                verified.push((receipt(alice, &doc_id, seq), Some(ts)));
            }
        }
        [plain, verified]
    }

    async fn open_seeded(scope: &AccountScope, docs: usize) -> SqliteDocStorage {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        seed(&storage, scope, docs).await;
        storage
    }

    #[tokio::test]
    async fn batched_commits_and_receipts_match_per_document_reference_rows_and_outcomes() {
        let alice = scope("alice@example.com");
        let bob = scope("bob@example.com");
        // Empty, one document, two documents, and counts past each read and write chunk.
        for docs in [0, 1, 2, 181, 451, 601] {
            let batched = open_seeded(&alice, docs).await;
            let reference = open_seeded(&alice, docs).await;
            let rows = commit_rows(docs);
            let entries: Vec<_> = rows
                .iter()
                .map(|(row, seq, acked)| (row, *seq, *acked))
                .collect();
            let prefixes = acked_prefixes(docs);

            let mut tx = batched.pool.begin().await.unwrap();
            let got = record_local_commits_on_tx(&mut tx, &alice, &entries, &prefixes)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let mut tx = reference.pool.begin().await.unwrap();
            let want = reference_record_local_commits(&mut tx, &alice, &entries, &prefixes)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(got, want, "advanced clocks for {docs} documents");
            assert_eq!(
                peer_clock_rows(&batched).await,
                peer_clock_rows(&reference).await,
                "rows after commits for {docs} documents"
            );

            for (pass, batch) in receipt_batches(&alice, &bob, docs).iter().enumerate() {
                let slots: Vec<_> = batch.iter().map(|(receipt, ts)| (receipt, *ts)).collect();
                let got = batched
                    .apply_receipt_slots(&alice, WORKSPACE, slots.iter().copied())
                    .await
                    .unwrap();
                let want = reference_apply_receipt_slots(&reference, &alice, &slots)
                    .await
                    .unwrap();
                assert_eq!(
                    got, want,
                    "outcome of receipt pass {pass} for {docs} documents"
                );
                assert_eq!(
                    peer_clock_rows(&batched).await,
                    peer_clock_rows(&reference).await,
                    "rows after receipt pass {pass} for {docs} documents"
                );
            }
        }
    }

    #[tokio::test]
    async fn batched_reads_skip_epoch_pushed_clock_and_writes_keep_cache_token() {
        let alice = scope("alice@example.com");
        let ledger_peer = receipt_ledger_peer_key(&alice);
        let docs = 452;
        let storage = open_seeded(&alice, docs).await;
        // Documents 1 and 6 store an epoch `pushed_clock`, which is no clock.
        let replay = [(receipt(&alice, &doc_id(1), 1), Some(0))];
        let slots: Vec<_> = replay.iter().map(|(receipt, ts)| (receipt, *ts)).collect();
        let outcome = storage
            .apply_receipt_slots(&alice, WORKSPACE, slots.iter().copied())
            .await
            .unwrap();
        assert_eq!(
            outcome.ignored_receipts, 1,
            "an epoch clock covers no replay"
        );

        let receipts: Vec<_> = (0..docs)
            .map(|index| {
                let seq = match index {
                    1 => 2,
                    index if index % 5 == 2 => 3,
                    _ => 4,
                };
                receipt(&alice, &doc_id(index), seq)
            })
            .collect();
        let outcome = storage
            .apply_commit_receipts_atomic(&alice, WORKSPACE, &receipts)
            .await
            .unwrap();
        assert_eq!(
            outcome.advanced_pushed_clocks.get(&doc_id(1)),
            Some(&ms(1002))
        );
        assert_eq!(
            outcome.accepted_receipt_seqs.get(&doc_id(6)),
            Some(&BTreeSet::from([LocalSeq(4)]))
        );
        assert!(!outcome.covered_pushed_clocks.contains_key(&doc_id(6)));
        let kept: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM peer_clocks \
             WHERE peer = $1 AND cache_token = 7 AND lifecycle LIKE '%[3,5,9]%'",
        )
        .bind(&ledger_peer)
        .fetch_one(&storage.pool)
        .await
        .unwrap();
        assert_eq!(kept, 90, "watermark writes keep a higher cache token");
    }

    #[test]
    fn change_flags_match_watermark_equality() {
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        let mut drained_changes = 0;
        for _ in 0..20_000 {
            let mut watermark = ContiguousSeqWatermark {
                contiguous_acked_seq: (next(3) > 0).then(|| next(4)),
                ..Default::default()
            };
            for _ in 0..next(6) {
                let seq = next(10);
                let prev = (next(4) > 0).then(|| 1000 + next(8) as i64);
                watermark.pending_commits.insert(
                    seq,
                    PendingSeqSlot {
                        prev_clock_ms: prev,
                        timestamp_ms: 1000 + next(10) as i64,
                    },
                );
                if next(2) == 0 {
                    watermark.out_of_order_acked_seqs.insert(next(10));
                }
            }
            let before = watermark.clone();
            let row = CommittedRow {
                doc_id: "doc".into(),
                prev_clock: (next(2) == 0).then(|| ms(1000 + next(10) as i64)),
                timestamp: ms(1000 + next(10) as i64),
            };
            let recorded = watermark.record_commit(LocalSeq(next(10)), &row, next(2) == 0);
            assert_eq!(
                recorded,
                watermark != before,
                "record_commit from {before:?}"
            );

            let before = watermark.clone();
            let pushed = (next(3) > 0).then(|| ms(1000 + next(12) as i64));
            let prefix = (next(3) == 0).then(|| next(10));
            let (_, changed) = watermark.drain_tracked(pushed, prefix);
            assert_eq!(changed, watermark != before, "drain from {before:?}");
            drained_changes += usize::from(changed);
        }
        assert!(
            drained_changes > 1_000,
            "the cases cover changed watermarks"
        );
    }
}
