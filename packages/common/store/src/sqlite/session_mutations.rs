//! Atomic flush of one workspace session's mutations in a single `BEGIN IMMEDIATE` transaction.

use std::collections::HashSet;

use super::{
    SqliteDocStorage,
    doc::{LOCAL_DELETED_DOC_PEER, PENDING_REMOTE_DELETE_PEER, is_empty_update},
    pushed_clock::{CommittedRow, PeerProof, SessionCommit, UpdateStamp, advance_on_tx},
    receipts::record_local_commits_on_tx,
    scope::parse_scoped_peer_key,
};
use crate::{LocalSeq, error::StoreResult, workspace_db::PendingDocUpdate};

impl SqliteDocStorage {
    /// Atomically delete `deleted_doc_ids`, record durable remote-delete tombstones, clear
    /// server-acknowledged tombstones, persist `updates` stamped by `update_stamps`, and advance
    /// `peer_clocks.pushed_clock` inside one `BEGIN IMMEDIATE` SQLite transaction. Any update
    /// targeting a `doc_id` in `deleted_doc_ids` is filtered out so a deleted document can never
    /// be resurrected inside the same batch.
    ///
    /// With `peer_proof`, `pushed_clock` of the peer moves along the rows that the peer holds
    /// (the rows of this batch stamped `held_by_peer` and `PeerProof::held_rows`) while each row
    /// took the slot right after it. This reads no row data. A row of another writer between two
    /// held rows stops the advance, and the result lists the document as behind.
    #[allow(clippy::too_many_arguments)]
    pub async fn apply_session_mutations_atomic(
        &self,
        deleted_doc_ids: &[String],
        tombstone_remote_deletes: &[String],
        acked_remote_deletes: &[String],
        updates: &[PendingDocUpdate],
        update_stamps: &[UpdateStamp],
        create_for_peer: Option<&str>,
        peer_proof: Option<PeerProof<'_>>,
        now_ms: i64,
    ) -> StoreResult<SessionCommit> {
        let deleted_set: HashSet<&str> = deleted_doc_ids.iter().map(String::as_str).collect();
        let mut kept = Vec::with_capacity(updates.len());
        let mut items: Vec<(&str, &[u8], i64)> = Vec::with_capacity(updates.len());
        for (i, u) in updates.iter().enumerate() {
            if is_empty_update(&u.update) || deleted_set.contains(u.doc_id.as_str()) {
                continue;
            }
            let stamp = update_stamps.get(i).copied().unwrap_or_default();
            kept.push((i, stamp.held_by_peer, stamp.local_seq));
            items.push((
                u.doc_id.as_str(),
                u.update.as_slice(),
                stamp.event_ms.unwrap_or(now_ms),
            ));
        }
        let mut commit = SessionCommit {
            rows: vec![None; updates.len()],
            ..SessionCommit::default()
        };
        let proof_is_empty = peer_proof.is_none_or(|proof| {
            proof.held_rows.is_empty()
                && proof.held_doc_ids.is_empty()
                && proof.acked_seq_prefixes.is_empty()
        });
        if deleted_doc_ids.is_empty()
            && tombstone_remote_deletes.is_empty()
            && acked_remote_deletes.is_empty()
            && items.is_empty()
            && proof_is_empty
        {
            return Ok(commit);
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        for doc_id in deleted_doc_ids {
            Self::delete_doc_on_tx(&mut tx, doc_id).await?;
            sqlx::query(
                "INSERT INTO peer_clocks (peer, doc_id, inventory_kind, lifecycle, lifecycle_changed_at) \
                 VALUES ($1, $2, 'tombstone', 'deleted', $3) \
                 ON CONFLICT(peer, doc_id) DO UPDATE SET inventory_kind = 'tombstone', \
                   lifecycle = 'deleted', lifecycle_changed_at = excluded.lifecycle_changed_at",
            )
            .bind(LOCAL_DELETED_DOC_PEER)
            .bind(doc_id)
            .bind(now_ms)
            .execute(&mut *tx)
            .await?;
        }
        for doc_id in tombstone_remote_deletes {
            sqlx::query(
                "INSERT INTO peer_clocks (peer, doc_id, inventory_kind, lifecycle, lifecycle_changed_at) \
                 VALUES ($1, $2, 'tombstone', 'deleted', $3) \
                 ON CONFLICT(peer, doc_id) DO UPDATE SET \
                   inventory_kind = 'tombstone', \
                   lifecycle = 'deleted', \
                   lifecycle_changed_at = excluded.lifecycle_changed_at",
            )
            .bind(PENDING_REMOTE_DELETE_PEER)
            .bind(doc_id)
            .bind(now_ms)
            .execute(&mut *tx)
            .await?;
        }
        for doc_id in acked_remote_deletes {
            if !tombstone_remote_deletes.iter().any(|d| d == doc_id) {
                sqlx::query("DELETE FROM peer_clocks WHERE peer = $1 AND doc_id = $2")
                    .bind(PENDING_REMOTE_DELETE_PEER)
                    .bind(doc_id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        let committed = Self::apply_updates_on_tx(&mut tx, &items, create_for_peer).await?;
        for ((index, _, _), row) in kept.iter().zip(committed) {
            commit.rows[*index] = row;
        }
        if let Some(proof) = peer_proof {
            let scoped_account = parse_scoped_peer_key(proof.peer);
            let acked_prefixes: Vec<_> = proof
                .acked_seq_prefixes
                .iter()
                .filter(|(doc_id, _)| !deleted_set.contains(doc_id.as_str()))
                .cloned()
                .collect();
            let seq_entries: Vec<(&CommittedRow, LocalSeq, bool)> = if scoped_account.is_some() {
                kept.iter()
                    .filter_map(|&(index, held_by_peer, local_seq)| {
                        let seq = local_seq?;
                        let row = commit.rows[index].as_ref()?;
                        Some((row, seq, held_by_peer))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let seq_advanced = if let Some(scope) = &scoped_account {
                record_local_commits_on_tx(&mut tx, scope, &seq_entries, &acked_prefixes).await?
            } else {
                Default::default()
            };
            // When bound to a scoped account, rows carrying a `LocalSeq` advance `pushed_clock`
            // exclusively through `record_local_commits_on_tx` (`ContiguousSeqWatermark`) so
            // out-of-order acks can never bypass an unacknowledged earlier sequence gap.
            let held: Vec<&CommittedRow> = proof
                .held_rows
                .iter()
                .chain(kept.iter().filter_map(|&(index, held_by_peer, local_seq)| {
                    if scoped_account.is_some() && local_seq.is_some() {
                        return None;
                    }
                    commit.rows[index].as_ref().filter(|_| held_by_peer)
                }))
                .collect();
            (commit.pushed_clocks, commit.behind_doc_ids) =
                advance_on_tx(&mut tx, proof, scoped_account.as_ref(), &held, &deleted_set).await?;
            for (doc_id, clock) in seq_advanced {
                commit
                    .pushed_clocks
                    .entry(doc_id.clone())
                    .and_modify(|existing| {
                        if existing.is_none_or(|prev| clock > prev) {
                            *existing = Some(clock);
                        }
                    })
                    .or_insert(Some(clock));
            }
        }
        tx.commit().await?;
        Ok(commit)
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDateTime;

    use super::*;
    use crate::sqlite::millis_to_naive_utc;

    const PEER: &str = "server";

    fn update(doc_id: &str) -> PendingDocUpdate {
        PendingDocUpdate {
            doc_id: doc_id.into(),
            update: vec![1, 2, 3],
        }
    }

    /// Flush one row of `doc_id` at `event_ms` and pass `held_rows` as peer-held rows of
    /// earlier flushes.
    async fn flush(
        storage: &SqliteDocStorage,
        doc_id: &str,
        event_ms: i64,
        held_by_peer: bool,
        held_rows: &[CommittedRow],
    ) -> SessionCommit {
        let stamp = UpdateStamp {
            event_ms: Some(event_ms),
            held_by_peer,
            local_seq: None,
        };
        let proof = PeerProof {
            peer: PEER,
            held_rows,
            held_doc_ids: &[],
            acked_seq_prefixes: &[],
        };
        storage
            .apply_session_mutations_atomic(
                &[],
                &[],
                &[],
                &[update(doc_id)],
                &[stamp],
                None,
                Some(proof),
                event_ms,
            )
            .await
            .unwrap()
    }

    async fn pushed(storage: &SqliteDocStorage, doc_id: &str) -> Option<NaiveDateTime> {
        storage
            .get_peer_pushed_clock(PEER, doc_id)
            .await
            .unwrap()
            .map(|clock| clock.timestamp)
    }

    #[tokio::test]
    async fn pushed_clock_moves_only_along_contiguous_peer_held_rows() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();

        // A remote row on a clean document moves `pushed_clock` in the same transaction, also when
        // the event time is behind the document clock.
        let base = flush(&storage, "doc", 1_000, true, &[]).await;
        assert_eq!(
            pushed(&storage, "doc").await,
            Some(millis_to_naive_utc(1_000))
        );
        assert!(base.behind_doc_ids.is_empty());
        flush(&storage, "doc", 900, true, &[]).await;
        assert_eq!(
            pushed(&storage, "doc").await,
            Some(millis_to_naive_utc(1_001))
        );

        // Own row A (not yet acknowledged), a row of another writer B, own row C.
        let a = flush(&storage, "doc", 2_000, false, &[]).await.rows[0]
            .clone()
            .unwrap();
        storage.push_update("doc", [7u8, 7], 2_000).await.unwrap();
        let c = flush(&storage, "doc", 2_000, false, &[]).await.rows[0]
            .clone()
            .unwrap();
        assert_eq!(
            (a.timestamp, c.prev_clock, c.timestamp),
            (
                millis_to_naive_utc(2_000),
                Some(millis_to_naive_utc(2_001)),
                millis_to_naive_utc(2_002)
            )
        );

        // The peer acknowledges C and A: the clock stops after A and the document is behind.
        let proof = [c.clone(), a.clone()];
        let commit = storage
            .apply_session_mutations_atomic(
                &[],
                &[],
                &[],
                &[],
                &[],
                None,
                Some(PeerProof {
                    peer: PEER,
                    held_rows: &proof,
                    held_doc_ids: &[],
                    acked_seq_prefixes: &[],
                }),
                3_000,
            )
            .await
            .unwrap();
        assert_eq!(pushed(&storage, "doc").await, Some(a.timestamp));
        assert_eq!(commit.behind_doc_ids, vec!["doc".to_string()]);

        // A remote row after a blocked row stays blocked, and with the missing row held the
        // chain runs through all of them.
        let remote = flush(&storage, "doc", 4_000, true, &[]).await;
        assert_eq!(pushed(&storage, "doc").await, Some(a.timestamp));
        let remote = remote.rows[0].clone().unwrap();
        let b = CommittedRow {
            doc_id: "doc".into(),
            prev_clock: Some(a.timestamp),
            timestamp: millis_to_naive_utc(2_001),
        };
        let commit = flush(&storage, "doc", 5_000, true, &[remote, c, b]).await;
        assert_eq!(
            pushed(&storage, "doc").await,
            Some(millis_to_naive_utc(5_000))
        );
        assert!(commit.behind_doc_ids.is_empty());

        // A row of a deleted document takes no slot and moves no clock.
        let commit = storage
            .apply_session_mutations_atomic(
                &["doc".to_string()],
                &[],
                &[],
                &[update("doc")],
                &[UpdateStamp {
                    event_ms: Some(6_000),
                    held_by_peer: true,
                    local_seq: None,
                }],
                None,
                Some(PeerProof {
                    peer: PEER,
                    held_rows: &[],
                    held_doc_ids: &[],
                    acked_seq_prefixes: &[],
                }),
                6_000,
            )
            .await
            .unwrap();
        assert_eq!(commit.rows, vec![None]);
        assert!(commit.pushed_clocks.is_empty());
    }
}
