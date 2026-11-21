//! Durable contiguous `LocalSeq` receipt watermarks stored inside the frozen `0.27.5` `peer_clocks`
//! table (`inventory_kind = 'receipt_watermark'`).
//!
//! Each `(AccountScope, doc_id)` tracks pending local commits keyed by monotonic [`LocalSeq`].
//! Out-of-order [`CommitReceipt`]s are persisted without advancing `pushed_clock` until every
//! earlier commit in the sequence has also been durably acknowledged.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use super::{
    SqliteDocStorage, millis_to_naive_utc, naive_utc_to_millis,
    pushed_clock::{CommittedRow, UPSERT_PUSHED_CLOCK, read_pushed_clock},
    scope::{receipt_ledger_peer_key, scoped_peer_key},
};
use crate::{AccountScope, CommitReceipt, LocalSeq, error::StoreResult};

pub(super) const RECEIPT_WATERMARK_KIND: &str = "receipt_watermark";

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
    /// acknowledged immediately before trying to advance the contiguous prefix.
    pub fn record_commit(&mut self, seq: LocalSeq, row: &CommittedRow, already_acked: bool) {
        if self
            .contiguous_acked_seq
            .is_some_and(|acked| seq.0 <= acked)
        {
            return;
        }
        let timestamp_ms = naive_utc_to_millis(row.timestamp);
        let slot = self
            .pending_commits
            .entry(seq.0)
            .or_insert_with(|| PendingSeqSlot {
                prev_clock_ms: row.prev_clock.map(naive_utc_to_millis),
                timestamp_ms,
            });
        if slot.timestamp_ms != timestamp_ms {
            return;
        }
        if already_acked {
            self.out_of_order_acked_seqs.insert(seq.0);
        }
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
        let mut pushed = current_pushed;
        let mut advanced = None;

        // Preserve proof that any pending slot already covered by `pushed_clock` (for example via
        // deferred content checks) is acknowledged, without advancing `contiguous_acked_seq` past
        // an unregistered sequence hole.
        if let Some(clock) = pushed {
            let covered: Vec<u64> = self
                .pending_commits
                .iter()
                .filter_map(|(&seq, &slot)| {
                    (millis_to_naive_utc(slot.timestamp_ms) <= clock).then_some(seq)
                })
                .collect();
            for seq in covered {
                self.out_of_order_acked_seqs.insert(seq);
            }
        }

        while let Some((&next_seq, &slot)) = self.pending_commits.first_key_value() {
            if self
                .contiguous_acked_seq
                .is_some_and(|acked| next_seq <= acked)
            {
                self.pending_commits.remove(&next_seq);
                self.out_of_order_acked_seqs.remove(&next_seq);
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
            self.out_of_order_acked_seqs.retain(|&seq| seq > acked);
        }
        advanced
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
    let row = sqlx::query(
        "SELECT lifecycle FROM peer_clocks \
         WHERE peer = $1 AND doc_id = $2 AND inventory_kind = $3",
    )
    .bind(ledger_peer)
    .bind(doc_id)
    .bind(RECEIPT_WATERMARK_KIND)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(ContiguousSeqWatermark::default());
    };
    let encoded: Option<String> = row.try_get("lifecycle")?;
    match encoded {
        Some(json) => Ok(serde_json::from_str(&json)?),
        None => Ok(ContiguousSeqWatermark::default()),
    }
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
    let before = watermark.clone();
    let further =
        watermark.drain_contiguous_advance_with_prefix(Some(pushed), acked_prefix.map(|seq| seq.0));
    if let Some(newer) = further {
        let peer = scoped_peer_key(scope);
        sqlx::query(UPSERT_PUSHED_CLOCK)
            .bind(&peer)
            .bind(doc_id)
            .bind(newer)
            .execute(&mut **tx)
            .await?;
    }
    if watermark != before {
        write_watermark_on_tx(tx, &ledger_peer, doc_id, &watermark).await?;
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
}
