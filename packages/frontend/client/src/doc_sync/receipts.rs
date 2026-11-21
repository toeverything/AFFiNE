//! Committed SQLite rows that can still move `peer_clocks.pushed_clock` once the server holds
//! them. A flush passes the rows the server holds, and SQLite moves `pushed_clock` along them
//! while each row took the slot right after it.

use std::collections::BTreeMap;

use affine_store::sqlite::{CommittedRow, naive_utc_to_millis};

use super::DocSyncCoordinator;

/// Most rows that a session keeps for `pushed_clock` advances. A row past the limit is not kept,
/// so its document waits for a content check or a reconciliation.
pub(crate) const MAX_CLOCK_RECEIPTS: usize = 4096;

#[derive(Clone, Debug)]
struct Receipt {
    row: CommittedRow,
    /// Local push that sent the row content, or `None` for content from the server.
    push_seq: Option<u64>,
    /// True once a flush passed the row as held.
    offered: bool,
}

impl Receipt {
    fn is_held(&self, doc_sync: &DocSyncCoordinator) -> bool {
        self.push_seq
            .is_none_or(|seq| doc_sync.is_push_acked(&self.row.doc_id, seq))
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ClockReceipts {
    docs: BTreeMap<String, Vec<Receipt>>,
    len: usize,
}

impl ClockReceipts {
    /// Keep `row`, whose content came from the server (`push_seq` `None`) or went out in local
    /// push `push_seq`. `offered` is true when the flush that wrote it passed it as held.
    pub(crate) fn record(&mut self, row: CommittedRow, push_seq: Option<u64>, offered: bool) {
        if self.len < MAX_CLOCK_RECEIPTS {
            self.docs
                .entry(row.doc_id.clone())
                .or_default()
                .push(Receipt {
                    row,
                    push_seq,
                    offered,
                });
            self.len += 1;
        }
    }

    /// SQLite timestamp of the row that this session wrote for this push.
    pub(crate) fn push_timestamp_ms(&self, doc_id: &str, seq: u64) -> Option<i64> {
        self.docs
            .get(doc_id)?
            .iter()
            .find(|receipt| receipt.push_seq == Some(seq))
            .map(|receipt| naive_utc_to_millis(receipt.row.timestamp))
    }

    /// The held rows of each document with a row that became held since the last flush. A
    /// document whose held rows a flush already passed waits for a new one.
    pub(crate) fn held_rows(&self, doc_sync: &DocSyncCoordinator) -> Vec<CommittedRow> {
        self.docs
            .values()
            .filter(|receipts| {
                receipts
                    .iter()
                    .any(|receipt| !receipt.offered && receipt.is_held(doc_sync))
            })
            .flatten()
            .filter(|receipt| receipt.is_held(doc_sync))
            .map(|receipt| receipt.row.clone())
            .collect()
    }

    /// Mark the held rows as passed to a committed flush.
    pub(crate) fn mark_offered(&mut self, doc_sync: &DocSyncCoordinator) {
        for receipt in self.docs.values_mut().flatten() {
            receipt.offered |= receipt.is_held(doc_sync);
        }
    }

    /// Drop the rows of `doc_id` that `pushed_clock` now covers and the rows whose push left
    /// without an acknowledgement. When all rows left are held, a row that no receipt can fill
    /// stops `pushed_clock` before them, so they are dropped too.
    pub(crate) fn settle(
        &mut self,
        doc_id: &str,
        doc_sync: &DocSyncCoordinator,
        covered: impl Fn(&CommittedRow) -> bool,
    ) {
        let Some(receipts) = self.docs.get_mut(doc_id) else {
            return;
        };
        let before = receipts.len();
        receipts.retain(|receipt| {
            !covered(&receipt.row)
                && receipt
                    .push_seq
                    .is_none_or(|seq| !doc_sync.is_push_abandoned(doc_id, seq))
        });
        if receipts.iter().all(|receipt| receipt.is_held(doc_sync)) {
            receipts.clear();
        }
        self.len -= before - receipts.len();
        if receipts.is_empty() {
            self.docs.remove(doc_id);
        }
    }

    pub(crate) fn forget(&mut self, doc_id: &str) {
        if let Some(receipts) = self.docs.remove(doc_id) {
            self.len -= receipts.len();
        }
    }
}
