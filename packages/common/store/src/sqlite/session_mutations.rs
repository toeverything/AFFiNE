//! Atomic flush of one workspace session's mutations in a single `BEGIN IMMEDIATE` transaction.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::NaiveDateTime;
use sqlx::{QueryBuilder, Row, Sqlite};

use super::{
    SqliteDocStorage,
    doc::{LOCAL_DELETED_DOC_PEER, PENDING_REMOTE_DELETE_PEER, is_empty_update},
    pushed_clock::{CommittedRow, PeerProof, SessionCommit, UpdateStamp, advance_on_tx},
    receipts::record_local_commits_on_tx,
    scope::parse_scoped_peer_key,
    sync::advance_peer_remote_clocks_on_tx,
};
use crate::{LocalSeq, error::StoreResult, workspace_db::PendingDocUpdate};

/// Result of applying one peer-only update and its catalog receipt.
#[derive(Debug, Eq, PartialEq)]
pub enum CatalogDocCommit {
    Written(CommittedRow),
    NeedsReconciliation,
    Deleted,
}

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
        self.apply_session_mutations_with_pulls(
            deleted_doc_ids,
            tombstone_remote_deletes,
            acked_remote_deletes,
            updates,
            update_stamps,
            create_for_peer,
            peer_proof,
            &BTreeMap::new(),
            now_ms,
        )
        .await
        .map(|(commit, _)| commit)
    }

    /// Commit foreground load receipts with the normal session updates that they cover.
    /// Return the receipts this transaction accepted. Zero carries no durable remote clock.
    #[allow(clippy::too_many_arguments)]
    pub async fn apply_session_mutations_with_pulls(
        &self,
        deleted_doc_ids: &[String],
        tombstone_remote_deletes: &[String],
        acked_remote_deletes: &[String],
        updates: &[PendingDocUpdate],
        update_stamps: &[UpdateStamp],
        create_for_peer: Option<&str>,
        peer_proof: Option<PeerProof<'_>>,
        pulled: &BTreeMap<&str, i64>,
        now_ms: i64,
    ) -> StoreResult<(SessionCommit, BTreeSet<String>)> {
        let (unique_deleted, mut deleted_set) = dedup(deleted_doc_ids);
        deleted_set.extend(deleted_doc_ids.first().map(String::as_str));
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
            && pulled.is_empty()
        {
            return Ok((commit, BTreeSet::new()));
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut live_pulls = BTreeMap::new();
        if peer_proof.is_some() {
            let remote_deletes: HashSet<_> = tombstone_remote_deletes
                .iter()
                .map(String::as_str)
                .collect();
            live_pulls.extend(
                pulled
                    .iter()
                    .filter(|(id, _)| !deleted_set.contains(**id) && !remote_deletes.contains(**id))
                    .map(|(&id, &timestamp)| (id, timestamp)),
            );
            let ids: Vec<_> = live_pulls.keys().copied().collect();
            for chunk in ids.chunks(IN_CHUNK) {
                let mut query = QueryBuilder::new("SELECT doc_id FROM peer_clocks WHERE peer IN (");
                query
                    .push_bind(PENDING_REMOTE_DELETE_PEER)
                    .push(", ")
                    .push_bind(LOCAL_DELETED_DOC_PEER)
                    .push(") AND doc_id");
                push_in(&mut query, chunk);
                for row in query.build().fetch_all(&mut *tx).await? {
                    live_pulls.remove(row.try_get::<&str, _>(0)?);
                }
            }
        }
        if unique_deleted.is_empty() {
            Self::delete_docs_on_tx(&mut tx, deleted_doc_ids, now_ms).await?;
        } else {
            // A document deleted after `meta.space_id` adds a fresh `cache_token` row to the
            // space document. Split the batch after each space document to keep that order.
            let space_ids: Vec<String> = sqlx::query_scalar("SELECT space_id FROM meta")
                .fetch_all(&mut *tx)
                .await?;
            let mut rest = unique_deleted.as_slice();
            while let Some(at) = rest.iter().position(|id| space_ids.iter().any(|s| s == id)) {
                let (head, tail) = rest.split_at(at + 1);
                Self::delete_docs_on_tx(&mut tx, head, now_ms).await?;
                rest = tail;
            }
            Self::delete_docs_on_tx(&mut tx, rest, now_ms).await?;
        }
        let (tombstones, tombstone_set) = dedup(tombstone_remote_deletes);
        let peer = PENDING_REMOTE_DELETE_PEER;
        match tombstones.as_slice() {
            [] => upsert_tombstones_on_tx(&mut tx, peer, tombstone_remote_deletes, now_ms).await?,
            many => upsert_tombstones_on_tx(&mut tx, peer, many, now_ms).await?,
        }
        let tombstoned = |id: &str| {
            tombstone_set.contains(id) || tombstone_remote_deletes.first().is_some_and(|t| t == id)
        };
        match acked_remote_deletes {
            [doc_id] if !tombstoned(doc_id) => {
                sqlx::query("DELETE FROM peer_clocks WHERE peer = $1 AND doc_id = $2")
                    .bind(peer)
                    .bind(doc_id)
                    .execute(&mut *tx)
                    .await?;
            }
            [] | [_] => {}
            _ => {
                let (mut to_clear, _) = dedup(acked_remote_deletes);
                to_clear.retain(|id| !tombstoned(id));
                for chunk in to_clear.chunks(IN_CHUNK) {
                    let mut qb = QueryBuilder::new("DELETE FROM peer_clocks WHERE peer = ");
                    qb.push_bind(peer).push(" AND doc_id");
                    push_in(&mut qb, chunk);
                    qb.build().execute(&mut *tx).await?;
                }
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
        if let Some(proof) = peer_proof
            && !live_pulls.is_empty()
        {
            let durable = live_pulls
                .iter()
                .filter(|(_, timestamp)| **timestamp > 0)
                .map(|(&id, &timestamp)| (id, timestamp))
                .collect();
            advance_peer_remote_clocks_on_tx(&mut tx, proof.peer, &durable).await?;
        }
        tx.commit().await?;
        Ok((commit, live_pulls.into_keys().map(str::to_owned).collect()))
    }

    /// Write remote bytes and their receipt in one transaction. The same writer lock guards
    /// the dirty-page check so another writer cannot slip a local edit under the pushed clock.
    pub async fn commit_catalog_doc(
        &self,
        peer: &str,
        id: &str,
        update_v1: &[u8],
        remote_ms: i64,
        now_ms: i64,
    ) -> StoreResult<CatalogDocCommit> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let row = sqlx::query(
            "SELECT COALESCE(c.timestamp, s.updated_at) AS head, p.pushed_clock, p.pending_create \
             FROM (SELECT $1 AS id) d LEFT JOIN clocks c ON c.doc_id = d.id \
             LEFT JOIN snapshots s ON s.doc_id = d.id \
             LEFT JOIN peer_clocks p ON p.peer = $2 AND p.doc_id = d.id",
        )
        .bind(id)
        .bind(peer)
        .fetch_one(&mut *tx)
        .await?;
        let head: Option<NaiveDateTime> = row.try_get("head")?;
        let pushed: Option<NaiveDateTime> = row.try_get("pushed_clock")?;
        let pending_create: Option<bool> = row.try_get("pending_create")?;
        if pending_create == Some(true)
            || head.is_some_and(|head| pushed.is_none_or(|clock| head > clock))
        {
            return Ok(CatalogDocCommit::NeedsReconciliation);
        }
        let Some(committed) = Self::apply_updates_on_tx(&mut tx, &[(id, update_v1, now_ms)], None)
            .await?
            .pop()
            .flatten()
        else {
            return Ok(CatalogDocCommit::Deleted);
        };
        // Zero is the storage sentinel for a missing pull receipt.
        if remote_ms > 0 {
            advance_peer_remote_clocks_on_tx(&mut tx, peer, &BTreeMap::from([(id, remote_ms)]))
                .await?;
        }
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, pushed_clock) VALUES ($1, $2, $3) \
             ON CONFLICT(peer, doc_id) DO UPDATE SET pushed_clock = excluded.pushed_clock",
        )
        .bind(peer)
        .bind(id)
        .bind(committed.timestamp)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(CatalogDocCommit::Written(committed))
    }

    /// Clear catalog receipts without removing local edits or their outbound acknowledgments.
    pub async fn invalidate_catalog_pulls(
        &self,
        peer: &str,
        all: bool,
        documents: &std::collections::BTreeSet<String>,
    ) -> StoreResult<()> {
        if !all && documents.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let sql = "UPDATE peer_clocks SET pulled_remote_clock = 0 WHERE peer = ";
        if all {
            sqlx::query("UPDATE peer_clocks SET pulled_remote_clock = 0 WHERE peer = $1")
                .bind(peer)
                .execute(&mut *tx)
                .await?;
        } else {
            for chunk in documents.iter().collect::<Vec<_>>().chunks(IN_CHUNK) {
                let mut query = QueryBuilder::new(sql);
                query.push_bind(peer).push(" AND doc_id");
                push_in(&mut query, chunk);
                query.build().execute(&mut *tx).await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Run `delete_doc_on_tx` and upsert a local delete tombstone for the distinct `doc_ids`,
    /// with one statement for each chunk and step of `delete_doc_on_tx`.
    async fn delete_docs_on_tx(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        doc_ids: &[impl AsRef<str>],
        now_ms: i64,
    ) -> StoreResult<()> {
        if let [doc_id] = doc_ids {
            Self::delete_doc_on_tx(tx, doc_id.as_ref()).await?;
        } else {
            for chunk in doc_ids.chunks(IN_CHUNK) {
                for (head, tail) in [
                    ("DELETE FROM updates WHERE doc_id", ""),
                    ("DELETE FROM snapshots WHERE doc_id", ""),
                    ("DELETE FROM clocks WHERE doc_id", ""),
                    ("DELETE FROM indexer_sync WHERE doc_id", ""),
                    (
                        "INSERT INTO peer_clocks (peer, doc_id, cache_token) \
                         SELECT peer_clocks.peer, meta.space_id, COUNT(*) \
                         FROM peer_clocks CROSS JOIN meta WHERE peer_clocks.doc_id",
                        " AND peer_clocks.pending_create = TRUE \
                         GROUP BY peer_clocks.peer, meta.space_id \
                         ON CONFLICT(peer, doc_id) DO UPDATE \
                         SET cache_token = peer_clocks.cache_token + excluded.cache_token",
                    ),
                    (
                        "UPDATE peer_clocks SET pending_create = FALSE WHERE doc_id",
                        " AND pending_create = TRUE",
                    ),
                    (
                        "DELETE FROM peer_clocks WHERE inventory_kind = 'receipt_watermark' \
                         AND doc_id",
                        "",
                    ),
                ] {
                    let mut qb = QueryBuilder::new(head);
                    push_in(&mut qb, chunk);
                    qb.push(tail);
                    qb.build().execute(&mut **tx).await?;
                }
            }
        }
        for chunk in doc_ids.chunks(IN_CHUNK) {
            let mut query =
                QueryBuilder::new("UPDATE peer_clocks SET pulled_remote_clock = 0 WHERE doc_id");
            push_in(&mut query, chunk);
            query.build().execute(&mut **tx).await?;
        }
        upsert_tombstones_on_tx(tx, LOCAL_DELETED_DOC_PEER, doc_ids, now_ms).await
    }
}

/// Keep each statement below 999 bound values: an `IN (...)` list and one more value, or
/// three values for each tombstone row.
const IN_CHUNK: usize = 450;
const TOMBSTONE_CHUNK: usize = 300;

/// The distinct `ids` in first-seen order and their set, both empty for less than two `ids`.
fn dedup(ids: &[String]) -> (Vec<&str>, HashSet<&str>) {
    if ids.len() < 2 {
        return Default::default();
    }
    let mut set = HashSet::with_capacity(ids.len());
    let mut unique = Vec::with_capacity(ids.len());
    unique.extend(ids.iter().map(String::as_str).filter(|id| set.insert(*id)));
    (unique, set)
}

fn push_in(qb: &mut QueryBuilder<Sqlite>, ids: &[impl AsRef<str>]) {
    qb.push(" IN (");
    let mut list = qb.separated(", ");
    for id in ids {
        list.push_bind(id.as_ref());
    }
    list.push_unseparated(")");
}

/// Upsert a `peer` tombstone for each of the distinct `doc_ids`.
async fn upsert_tombstones_on_tx(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    peer: &str,
    doc_ids: &[impl AsRef<str>],
    now_ms: i64,
) -> StoreResult<()> {
    if let [doc_id] = doc_ids {
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, inventory_kind, lifecycle, lifecycle_changed_at) \
             VALUES ($1, $2, 'tombstone', 'deleted', $3) \
             ON CONFLICT(peer, doc_id) DO UPDATE SET inventory_kind = 'tombstone', \
               lifecycle = 'deleted', lifecycle_changed_at = excluded.lifecycle_changed_at",
        )
        .bind(peer)
        .bind(doc_id.as_ref())
        .bind(now_ms)
        .execute(&mut **tx)
        .await?;
    } else {
        for chunk in doc_ids.chunks(TOMBSTONE_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "INSERT INTO peer_clocks (peer, doc_id, inventory_kind, lifecycle, lifecycle_changed_at) ",
            );
            qb.push_values(chunk, |mut row, doc_id| {
                row.push_bind(peer)
                    .push_bind(doc_id.as_ref())
                    .push("'tombstone'")
                    .push("'deleted'")
                    .push_bind(now_ms);
            });
            qb.push(
                " ON CONFLICT(peer, doc_id) DO UPDATE SET inventory_kind = 'tombstone', \
                 lifecycle = 'deleted', lifecycle_changed_at = excluded.lifecycle_changed_at",
            );
            qb.build().execute(&mut **tx).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDateTime;
    use sqlx::AssertSqlSafe;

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

    /// The per-document statements that `apply_session_mutations_atomic` ran before it used
    /// batches, without a peer proof.
    async fn apply_one_by_one(
        storage: &SqliteDocStorage,
        deleted: &[String],
        tombstones: &[String],
        acked: &[String],
        updates: &[PendingDocUpdate],
        now_ms: i64,
    ) {
        let mut tx = storage.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
        for doc_id in deleted {
            SqliteDocStorage::delete_doc_on_tx(&mut tx, doc_id)
                .await
                .unwrap();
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
            .await
            .unwrap();
        }
        for doc_id in tombstones {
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
            .await
            .unwrap();
        }
        for doc_id in acked {
            if !tombstones.iter().any(|d| d == doc_id) {
                sqlx::query("DELETE FROM peer_clocks WHERE peer = $1 AND doc_id = $2")
                    .bind(PENDING_REMOTE_DELETE_PEER)
                    .bind(doc_id)
                    .execute(&mut *tx)
                    .await
                    .unwrap();
            }
        }
        let items: Vec<(&str, &[u8], i64)> = updates
            .iter()
            .filter(|u| !deleted.contains(&u.doc_id))
            .map(|u| (u.doc_id.as_str(), u.update.as_slice(), now_ms))
            .collect();
        SqliteDocStorage::apply_updates_on_tx(&mut tx, &items, Some(PEER))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// Seed `docs` with rows in every table that a delete touches, `pending_create` and
    /// `receipt_watermark` rows of two peers, and remote delete tombstones.
    async fn seeded(docs: &[String], space_id: Option<&str>) -> SqliteDocStorage {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        if let Some(space_id) = space_id {
            storage.set_space_id(space_id).await.unwrap();
        }
        let mut tx = storage.pool.begin().await.unwrap();
        for (i, doc_id) in docs.iter().enumerate() {
            for sql in [
                "INSERT INTO updates (doc_id, created_at, data) VALUES ($1, 1, x'01')",
                "INSERT INTO updates (doc_id, created_at, data) VALUES ($1, 2, x'02')",
                "INSERT INTO snapshots (doc_id, data, created_at, updated_at) \
                 VALUES ($1, x'03', 1, 1)",
                "INSERT INTO clocks (doc_id, timestamp) VALUES ($1, 2)",
                "INSERT INTO indexer_sync (doc_id, indexed_clock) VALUES ($1, 2)",
            ] {
                sqlx::query(sql)
                    .bind(doc_id)
                    .execute(&mut *tx)
                    .await
                    .unwrap();
            }
            for (peer, pending, kind) in [
                (
                    PEER,
                    i % 2 == 0,
                    (i % 4 == 0).then_some("receipt_watermark"),
                ),
                (
                    "receipt:v1:a",
                    i % 3 != 1,
                    (i % 2 == 1).then_some("receipt_watermark"),
                ),
                (PENDING_REMOTE_DELETE_PEER, i % 5 == 0, None),
                (LOCAL_DELETED_DOC_PEER, i % 7 == 0, None),
            ] {
                if (i + peer.len()) % 4 == 3 {
                    continue;
                }
                sqlx::query(
                    "INSERT INTO peer_clocks (peer, doc_id, pending_create, inventory_kind, \
                     cache_token) VALUES ($1, $2, $3, $4, $5)",
                )
                .bind(peer)
                .bind(doc_id)
                .bind(pending)
                .bind(kind)
                .bind(i64::try_from(i % 4).unwrap())
                .execute(&mut *tx)
                .await
                .unwrap();
            }
        }
        tx.commit().await.unwrap();
        storage
    }

    /// Every row of every table that the mutations touch, each column through `quote()`.
    async fn dump(storage: &SqliteDocStorage) -> Vec<String> {
        let mut rows = Vec::new();
        for table in [
            "meta",
            "updates",
            "snapshots",
            "clocks",
            "indexer_sync",
            "peer_clocks",
        ] {
            let columns: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT name FROM pragma_table_info('{table}')"
            )))
            .fetch_all(&storage.pool)
            .await
            .unwrap();
            let quoted: Vec<String> = columns.iter().map(|c| format!("quote({c})")).collect();
            let sql = format!(
                "SELECT '{table}' || '|' || {} AS row FROM {table} ORDER BY row",
                quoted.join(" || '|' || ")
            );
            rows.extend(
                sqlx::query_scalar::<_, String>(AssertSqlSafe(sql))
                    .fetch_all(&storage.pool)
                    .await
                    .unwrap(),
            );
        }
        rows
    }

    #[tokio::test]
    async fn batched_deletes_and_tombstones_match_one_by_one_statements() {
        // Each list is space-separated parts: `a..b` adds `doc-a` up to `doc-(b-1)`, `ws` adds the
        // space document.
        let list = |spec: &str| -> Vec<String> {
            let mut ids = Vec::new();
            for part in spec.split_whitespace() {
                match part.split_once("..") {
                    Some((a, b)) => ids.extend(
                        (a.parse::<usize>().unwrap()..b.parse().unwrap())
                            .map(|i| format!("doc-{i:03}")),
                    ),
                    None => ids.push(part.to_string()),
                }
            }
            ids
        };
        let docs = list("0..460 ws");
        // (name, space id, deleted, remote tombstones, acked remote deletes, updates)
        let cases = [
            ("empty", Some("ws"), "", "", "", ""),
            ("one each", Some("ws"), "0..1", "1..2", "2..3", "3..4"),
            ("acked all tombstoned", Some("ws"), "", "0..1", "0..1", ""),
            (
                "acked all tombstoned many",
                Some("ws"),
                "",
                "0..3",
                "2..3 0..2",
                "",
            ),
            (
                "two with duplicates",
                Some("ws"),
                "0..2 1..2",
                "0..2",
                "1..3",
                "0..4",
            ),
            (
                "space doc in the middle",
                Some("ws"),
                "0..3 ws 3..9 ws",
                "ws",
                "8..12",
                "ws 5..12",
            ),
            (
                "space doc first and last",
                Some("ws"),
                "ws 0..5 ws",
                "4..6",
                "4..8",
                "",
            ),
            ("meta empty", None, "0..3 ws 3..6", "0..2", "1..4", "0..8"),
            (
                "301",
                Some("ws"),
                "0..301",
                "150..451",
                "100..401",
                "290..310",
            ),
            (
                "451 with overlap",
                Some("ws"),
                "0..451 0..10",
                "0..451 3..4",
                "300..460 0..451",
                "440..460",
            ),
            (
                "451 around space doc",
                Some("ws"),
                "0..200 ws 200..451",
                "451..460",
                "0..460",
                "",
            ),
        ];
        for (name, space_id, deleted, tombstones, acked, update_ids) in cases {
            let (deleted, tombstones, acked) = (list(deleted), list(tombstones), list(acked));
            let updates: Vec<PendingDocUpdate> =
                list(update_ids).iter().map(|id| update(id)).collect();
            let batched = seeded(&docs, space_id).await;
            batched
                .apply_session_mutations_atomic(
                    &deleted,
                    &tombstones,
                    &acked,
                    &updates,
                    &[],
                    Some(PEER),
                    None,
                    7_000,
                )
                .await
                .unwrap();
            let reference = seeded(&docs, space_id).await;
            apply_one_by_one(&reference, &deleted, &tombstones, &acked, &updates, 7_000).await;
            let (got, want) = (dump(&batched).await, dump(&reference).await);
            assert!(got.len() > docs.len(), "{name}: {} rows", got.len());
            assert!(
                got == want,
                "{name}: batched rows differ from one-by-one rows"
            );
        }
    }
}
