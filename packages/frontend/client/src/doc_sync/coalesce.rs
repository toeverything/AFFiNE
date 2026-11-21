//! One push on the wire for each document.
//!
//! While the receipt of a local push of a document is out, the next local updates of that
//! document wait here and merge into one push, as the `0.27.5` document peer does. Each update
//! still takes its own sequence number when it is written, so the rows that it stamps settle
//! as before: the merged push goes out with the highest number of its updates, and its receipt
//! acknowledges every number that it carries.

use std::collections::BTreeMap;

use affine_store::{LocalSeq, PeerSyncState, PushIntent};
use blocksuite_playground_doc::crdt_v1::merge_crdt_updates_v1;

use super::DocSyncCoordinator;
use crate::{remote::PushUpdate, session::WorkspaceSession};

/// The longest time that updates wait for the receipt of the push before them. A receipt that
/// does not come in this time lets them go out without it.
pub const HELD_PUSH_MAX_WAIT_MS: i64 = 2_000;

/// The newest local push of a document that went to the peer and has no receipt yet.
#[derive(Clone, Debug)]
struct LivePush {
    seq: u64,
    sent_at_ms: i64,
}

/// Local updates of a document that wait for the receipt of its live push.
#[derive(Clone, Debug, Default)]
pub(super) struct HeldPush {
    updates: Vec<Vec<u8>>,
    seqs: Vec<u64>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct PushCoalescer {
    live: BTreeMap<String, LivePush>,
    held: BTreeMap<String, HeldPush>,
    /// The other sequence numbers that each merged push carries, by document and push.
    covers: BTreeMap<(String, u64), Vec<u64>>,
}

impl DocSyncCoordinator {
    /// Whether a new local update of `doc_id` waits for the receipt of the push before it.
    pub(crate) fn holds_next_push(&self, doc_id: &str) -> bool {
        self.coalescer.live.contains_key(doc_id)
    }

    /// Record the push of `doc_id` that went to the peer with `seq` and carries `covers` too.
    pub(crate) fn note_live_push(&mut self, doc_id: &str, seq: u64, covers: Vec<u64>, now_ms: i64) {
        self.coalescer.live.insert(
            doc_id.to_owned(),
            LivePush {
                seq,
                sent_at_ms: now_ms,
            },
        );
        if !covers.is_empty() {
            self.coalescer
                .covers
                .insert((doc_id.to_owned(), seq), covers);
        }
    }

    /// Record that push `seq` of `doc_id` carries `covers` too, without a live push.
    fn note_push_covers(&mut self, doc_id: &str, seq: u64, covers: Vec<u64>) {
        self.coalescer
            .covers
            .insert((doc_id.to_owned(), seq), covers);
    }

    /// Keep a local update of `doc_id` with its sequence number until the live push settles.
    pub(crate) fn hold_push(&mut self, doc_id: &str, seq: u64, update: Vec<u8>) {
        let held = self.coalescer.held.entry(doc_id.to_owned()).or_default();
        held.updates.push(update);
        held.seqs.push(seq);
    }

    /// The number of documents with updates that wait for a receipt.
    pub(crate) fn held_push_count(&self) -> usize {
        self.coalescer.held.len()
    }

    /// Take the waiting updates of every document whose live push settled, or waited too long.
    /// With `force`, take them all: the peer is not ready, so it queues them itself.
    fn take_released_pushes(&mut self, now_ms: i64, force: bool) -> Vec<(String, HeldPush)> {
        let released: Vec<String> = self
            .coalescer
            .held
            .keys()
            .filter(|doc_id| {
                force
                    || self.coalescer.live.get(*doc_id).is_none_or(|live| {
                        now_ms.saturating_sub(live.sent_at_ms) >= HELD_PUSH_MAX_WAIT_MS
                            || self
                                .entries
                                .get(*doc_id)
                                .is_none_or(|entry| !entry.in_flight_pushes.contains(&live.seq))
                    })
            })
            .cloned()
            .collect();
        released
            .into_iter()
            .filter_map(|doc_id| {
                self.coalescer.live.remove(&doc_id);
                let held = self.coalescer.held.remove(&doc_id)?;
                Some((doc_id, held))
            })
            .collect()
    }

    /// Take the waiting updates of `doc_id`, whatever its live push.
    fn take_held_push(&mut self, doc_id: &str) -> Option<(String, HeldPush)> {
        let held = self.coalescer.held.remove(doc_id)?;
        self.coalescer.live.remove(doc_id);
        Some((doc_id.to_owned(), held))
    }

    /// Put back updates that the peer did not take, before the ones that came since.
    fn restore_held_push(&mut self, doc_id: String, mut held: HeldPush) {
        if let Some(newer) = self.coalescer.held.remove(&doc_id) {
            held.updates.extend(newer.updates);
            held.seqs.extend(newer.seqs);
        }
        self.coalescer.held.insert(doc_id, held);
    }

    /// The other sequence numbers that push `seq` of `doc_id` carries. A live push stops being
    /// live with its receipt.
    pub(super) fn take_push_covers(&mut self, doc_id: &str, seq: u64) -> Vec<u64> {
        if self
            .coalescer
            .live
            .get(doc_id)
            .is_some_and(|live| live.seq == seq)
        {
            self.coalescer.live.remove(doc_id);
        }
        self.coalescer
            .covers
            .remove(&(doc_id.to_owned(), seq))
            .unwrap_or_default()
    }

    /// Forget every live push: their connection is gone.
    pub(super) fn clear_live_pushes(&mut self) {
        self.coalescer.live.clear();
    }

    /// Forget the live push and the waiting updates of a document that stops syncing. The
    /// sequence numbers of the updates leave with the pushes in flight.
    pub(super) fn drop_coalesced(&mut self, doc_id: &str) {
        self.coalescer.live.remove(doc_id);
        self.coalescer.held.remove(doc_id);
        self.coalescer.covers.retain(|(doc, _), _| doc != doc_id);
    }
}

impl WorkspaceSession {
    /// Send the waiting updates whose live push settled or waited too long. While the peer is
    /// not ready, send them all: the peer queues them itself, as it did before they waited.
    pub(crate) fn release_held_pushes(&mut self, now_ms: i64) {
        let Some(peer) = &self.sync else {
            return;
        };
        let force = peer.state() != PeerSyncState::Ready;
        let released = self.doc_sync.take_released_pushes(now_ms, force);
        self.send_held_pushes(released, now_ms);
    }

    /// Send the waiting updates of `doc_id` now, so that a push that cannot wait for them goes
    /// out after them.
    pub(crate) fn release_held_push_of(&mut self, doc_id: &str, now_ms: i64) {
        let released = self.doc_sync.take_held_push(doc_id);
        self.send_held_pushes(released.into_iter().collect(), now_ms);
    }

    fn send_held_pushes(&mut self, released: Vec<(String, HeldPush)>, now_ms: i64) {
        for (doc_id, held) in released {
            let (Some(address), Some(peer)) = (self.doc_address(&doc_id), self.sync.as_mut())
            else {
                self.doc_sync.restore_held_push(doc_id, held);
                continue;
            };
            let ready = peer.state() == PeerSyncState::Ready;
            // One push with the highest number carries all of them. Updates that do not merge
            // go out one by one, each with its own number.
            let updates: Vec<&[u8]> = held.updates.iter().map(Vec::as_slice).collect();
            let merged = merge_crdt_updates_v1(&updates).ok();
            let pushes: Vec<(u64, Vec<u8>, Vec<u64>)> = match (merged, held.seqs.split_last()) {
                (Some(update), Some((&last, covers))) => vec![(last, update, covers.to_vec())],
                _ => held
                    .seqs
                    .iter()
                    .zip(&held.updates)
                    .map(|(&seq, update)| (seq, update.clone(), Vec::new()))
                    .collect(),
            };
            for (index, (seq, update_v1, covers)) in pushes.into_iter().enumerate() {
                let pushed = peer.push(
                    PushUpdate {
                        address: address.clone(),
                        seq: LocalSeq(seq),
                        update_v1,
                        intent: PushIntent::Update,
                    },
                    now_ms,
                );
                if pushed.is_err() {
                    // Keep this push and the ones after it for the next tick, in their order.
                    let kept = HeldPush {
                        updates: held.updates[index..].to_vec(),
                        seqs: held.seqs[index..].to_vec(),
                    };
                    self.doc_sync.restore_held_push(doc_id.clone(), kept);
                    break;
                }
                if ready {
                    self.doc_sync.note_live_push(&doc_id, seq, covers, now_ms);
                } else if !covers.is_empty() {
                    self.doc_sync.note_push_covers(&doc_id, seq, covers);
                }
            }
        }
    }
}
