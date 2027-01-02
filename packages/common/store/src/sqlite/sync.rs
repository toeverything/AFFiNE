use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDateTime;
use sqlx::{QueryBuilder, Row, Sqlite};

use super::{
    DocClock, PeerWorkspaceState, SqliteDocStorage, WorkspaceDocInventory,
    decode_opt_sqlite_timestamp, decode_sqlite_timestamp, millis_to_naive_utc, naive_utc_to_millis,
};
use crate::{AccountScope, PeerSyncEvent, error::StoreResult};

fn row_to_doc_clock(row: &sqlx::sqlite::SqliteRow) -> StoreResult<DocClock> {
    Ok(DocClock {
        doc_id: row.try_get("doc_id")?,
        timestamp: decode_sqlite_timestamp(row, "timestamp")?,
    })
}

#[derive(Clone, Copy)]
enum PeerClockColumn {
    Remote,
    PulledRemote,
    Pushed,
}

impl PeerClockColumn {
    const fn select_sql(self) -> &'static str {
        match self {
            Self::Remote => "SELECT remote_clock FROM peer_clocks WHERE peer = $1 AND doc_id = $2",
            Self::PulledRemote => {
                "SELECT pulled_remote_clock FROM peer_clocks WHERE peer = $1 AND doc_id = $2"
            }
            Self::Pushed => "SELECT pushed_clock FROM peer_clocks WHERE peer = $1 AND doc_id = $2",
        }
    }

    const fn upsert_sql(self) -> &'static str {
        match self {
            Self::Remote => {
                "INSERT INTO peer_clocks (peer, doc_id, remote_clock) VALUES ($1, $2, $3) \
                 ON CONFLICT(peer, doc_id) DO UPDATE SET remote_clock = excluded.remote_clock;"
            }
            Self::PulledRemote => {
                "INSERT INTO peer_clocks (peer, doc_id, pulled_remote_clock) VALUES ($1, $2, $3) \
                 ON CONFLICT(peer, doc_id) DO UPDATE SET pulled_remote_clock = excluded.pulled_remote_clock;"
            }
            Self::Pushed => {
                "INSERT INTO peer_clocks (peer, doc_id, pushed_clock) VALUES ($1, $2, $3) \
                 ON CONFLICT(peer, doc_id) DO UPDATE SET pushed_clock = excluded.pushed_clock;"
            }
        }
    }
}

impl SqliteDocStorage {
    async fn advance_peer_clock_column(
        &self,
        column: PeerClockColumn,
        peer: &str,
        doc_id: &str,
        clock: NaiveDateTime,
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let existing: Option<NaiveDateTime> = sqlx::query(column.select_sql())
            .bind(peer)
            .bind(doc_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(|row| decode_sqlite_timestamp(&row, 0))
            .transpose()?;
        if existing.is_some_and(|current| clock <= current) {
            return Ok(());
        }
        sqlx::query(column.upsert_sql())
            .bind(peer)
            .bind(doc_id)
            .bind(clock)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn get_peer_remote_clocks(&self, peer: &str) -> StoreResult<Vec<DocClock>> {
        let rows =
            sqlx::query("SELECT doc_id, remote_clock AS timestamp FROM peer_clocks WHERE peer = ?")
                .bind(peer)
                .fetch_all(&self.pool)
                .await?;
        rows.iter().map(row_to_doc_clock).collect()
    }

    pub async fn get_peer_remote_clock(
        &self,
        peer: &str,
        doc_id: &str,
    ) -> StoreResult<Option<DocClock>> {
        let row = sqlx::query(
            "SELECT doc_id, remote_clock AS timestamp FROM peer_clocks \
             WHERE peer = ? AND doc_id = ?",
        )
        .bind(peer)
        .bind(doc_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_doc_clock).transpose()
    }

    pub async fn set_peer_remote_clock(
        &self,
        peer: &str,
        doc_id: &str,
        clock: NaiveDateTime,
    ) -> StoreResult<()> {
        self.advance_peer_clock_column(PeerClockColumn::Remote, peer, doc_id, clock)
            .await
    }

    pub async fn get_peer_pulled_remote_clocks(&self, peer: &str) -> StoreResult<Vec<DocClock>> {
        let rows = sqlx::query(
            "SELECT doc_id, pulled_remote_clock AS timestamp FROM peer_clocks WHERE peer = ?",
        )
        .bind(peer)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_doc_clock).collect()
    }

    pub async fn get_peer_pulled_remote_clock(
        &self,
        peer: &str,
        doc_id: &str,
    ) -> StoreResult<Option<DocClock>> {
        let row = sqlx::query(
            "SELECT doc_id, pulled_remote_clock AS timestamp FROM peer_clocks \
             WHERE peer = ? AND doc_id = ?",
        )
        .bind(peer)
        .bind(doc_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_doc_clock).transpose()
    }

    pub async fn set_peer_pulled_remote_clock(
        &self,
        peer: &str,
        doc_id: &str,
        clock: NaiveDateTime,
    ) -> StoreResult<()> {
        self.advance_peer_clock_column(PeerClockColumn::PulledRemote, peer, doc_id, clock)
            .await
    }

    pub async fn get_peer_pushed_clocks(&self, peer: &str) -> StoreResult<Vec<DocClock>> {
        let rows =
            sqlx::query("SELECT doc_id, pushed_clock AS timestamp FROM peer_clocks WHERE peer = ?")
                .bind(peer)
                .fetch_all(&self.pool)
                .await?;
        rows.iter().map(row_to_doc_clock).collect()
    }

    pub async fn get_peer_pushed_clock(
        &self,
        peer: &str,
        doc_id: &str,
    ) -> StoreResult<Option<DocClock>> {
        let row = sqlx::query(
            "SELECT doc_id, pushed_clock AS timestamp FROM peer_clocks \
             WHERE peer = ? AND doc_id = ?",
        )
        .bind(peer)
        .bind(doc_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_doc_clock).transpose()
    }

    pub async fn set_peer_pushed_clock(
        &self,
        peer: &str,
        doc_id: &str,
        clock: NaiveDateTime,
    ) -> StoreResult<()> {
        self.advance_peer_clock_column(PeerClockColumn::Pushed, peer, doc_id, clock)
            .await
    }

    /// List all document IDs whose local `clocks.timestamp` is strictly newer than
    /// `peer_clocks.pushed_clock` for `peer` (or that have no `peer_clocks` row for `peer`).
    pub async fn list_unpushed_doc_ids(&self, peer: &str) -> StoreResult<Vec<String>> {
        Ok(self
            .list_unpushed_doc_clocks(peer)
            .await?
            .into_iter()
            .map(|(doc_id, _)| doc_id)
            .collect())
    }

    /// List `(doc_id, local_clock_ms)` pairs for all documents whose local `clocks.timestamp` is
    /// strictly newer than `peer_clocks.pushed_clock` for `peer` (or lacking a `peer_clocks` row).
    pub async fn list_unpushed_doc_clocks(&self, peer: &str) -> StoreResult<Vec<(String, i64)>> {
        let rows = sqlx::query(
            "SELECT c.doc_id, c.timestamp AS local_clock, pc.pushed_clock AS pushed_clock \
             FROM clocks c \
             LEFT JOIN peer_clocks pc ON pc.peer = ? AND pc.doc_id = c.doc_id \
             ORDER BY c.doc_id",
        )
        .bind(peer)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::new();
        for row in rows {
            let local_clock = decode_sqlite_timestamp(&row, "local_clock")?;
            let pushed_clock = decode_opt_sqlite_timestamp(&row, "pushed_clock")?;
            if pushed_clock.is_none_or(|pushed| local_clock > pushed) {
                let doc_id: String = row.try_get("doc_id")?;
                out.push((doc_id, naive_utc_to_millis(local_clock)));
            }
        }
        Ok(out)
    }

    pub async fn get_peer_workspace_state(
        &self,
        peer: &str,
        root_doc_id: &str,
    ) -> StoreResult<PeerWorkspaceState> {
        let mut tx = self.pool.begin().await?;
        let records = sqlx::query(
            "SELECT doc_id, remote_clock, inventory_kind, lifecycle, lifecycle_changed_at, \
             pending_create, inventory_ready, cache_token FROM peer_clocks WHERE peer = ?",
        )
        .bind(peer)
        .fetch_all(&mut *tx)
        .await?;

        let mut state = PeerWorkspaceState {
            cache_token: 0,
            ready: false,
            docs: Vec::new(),
            clocks: HashMap::new(),
        };

        for record in records {
            let doc_id: String = record.try_get("doc_id")?;
            if doc_id == root_doc_id {
                state.cache_token = record.try_get("cache_token")?;
                state.ready = record.try_get("inventory_ready")?;
            }
            let kind: Option<String> = record.try_get("inventory_kind")?;
            let pending: bool = record.try_get("pending_create")?;
            let remote_clock = decode_sqlite_timestamp(&record, "remote_clock")?;
            let timestamp = naive_utc_to_millis(remote_clock);

            if kind.as_deref() == Some("doc") || pending {
                state.docs.push(WorkspaceDocInventory {
                    doc_id,
                    timestamp,
                    lifecycle: record.try_get("lifecycle")?,
                    lifecycle_changed_at: record.try_get("lifecycle_changed_at")?,
                    pending_create: pending,
                });
            } else if kind.as_deref() == Some("reserved") {
                state.clocks.insert(doc_id, timestamp);
            }
        }
        tx.commit().await?;
        Ok(state)
    }

    pub async fn invalidate_peer_workspace_state(
        &self,
        peer: &str,
        root_doc_id: &str,
    ) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, cache_token) VALUES ($1, $2, 1) \
             ON CONFLICT(peer, doc_id) DO UPDATE SET cache_token = cache_token + 1",
        )
        .bind(peer)
        .bind(root_doc_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn install_peer_workspace_state(
        &self,
        peer: &str,
        root_doc_id: &str,
        cache_token: i64,
        docs: &[WorkspaceDocInventory],
        clocks: &HashMap<String, i64>,
    ) -> StoreResult<bool> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id) VALUES ($1, $2) \
             ON CONFLICT(peer, doc_id) DO NOTHING",
        )
        .bind(peer)
        .bind(root_doc_id)
        .execute(&mut *tx)
        .await?;

        let installed = sqlx::query(
            "UPDATE peer_clocks SET cache_token = cache_token + 1, inventory_ready = TRUE \
             WHERE peer = $1 AND doc_id = $2 AND cache_token = $3",
        )
        .bind(peer)
        .bind(root_doc_id)
        .bind(cache_token)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if installed == 0 {
            return Ok(false);
        }

        sqlx::query(
            "UPDATE peer_clocks SET inventory_kind = NULL, lifecycle = NULL, \
             lifecycle_changed_at = NULL WHERE peer = ?",
        )
        .bind(peer)
        .execute(&mut *tx)
        .await?;

        let mut existing_clocks: HashMap<String, NaiveDateTime> = HashMap::new();
        for row in sqlx::query("SELECT doc_id, remote_clock FROM peer_clocks WHERE peer = ?")
            .bind(peer)
            .fetch_all(&mut *tx)
            .await?
        {
            existing_clocks.insert(row.try_get(0)?, decode_sqlite_timestamp(&row, 1)?);
        }

        // Each statement binds at most 750 values, below the SQLite limit of 999.
        let clocks: Vec<(&String, NaiveDateTime)> = clocks
            .iter()
            .map(|(doc_id, &timestamp)| {
                let incoming = millis_to_naive_utc(timestamp);
                let next = existing_clocks
                    .get(doc_id.as_str())
                    .copied()
                    .map_or(incoming, |current| current.max(incoming));
                existing_clocks.insert((*doc_id).clone(), next);
                (doc_id, next)
            })
            .collect();
        for chunk in clocks.chunks(250) {
            let mut qb = QueryBuilder::new(
                "INSERT INTO peer_clocks (peer, doc_id, remote_clock, inventory_kind) ",
            );
            qb.push_values(chunk, |mut row, (doc_id, timestamp)| {
                row.push_bind(peer)
                    .push_bind(doc_id.as_str())
                    .push_bind(*timestamp)
                    .push("'reserved'");
            });
            qb.push(
                " ON CONFLICT(peer, doc_id) DO UPDATE SET \
                 remote_clock = excluded.remote_clock, \
                 inventory_kind = 'reserved'",
            );
            qb.build().execute(&mut *tx).await?;
        }

        let docs_with_clocks: Vec<(&WorkspaceDocInventory, NaiveDateTime)> = docs
            .iter()
            .map(|doc| {
                let incoming = millis_to_naive_utc(doc.timestamp);
                let next = existing_clocks
                    .get(doc.doc_id.as_str())
                    .copied()
                    .map_or(incoming, |current| current.max(incoming));
                existing_clocks.insert(doc.doc_id.clone(), next);
                (doc, next)
            })
            .collect();
        for chunk in docs_with_clocks.chunks(150) {
            let mut qb = QueryBuilder::new(
                "INSERT INTO peer_clocks (\
                   peer, doc_id, remote_clock, inventory_kind, lifecycle, lifecycle_changed_at\
                 ) ",
            );
            qb.push_values(chunk, |mut row, (doc, timestamp)| {
                row.push_bind(peer)
                    .push_bind(doc.doc_id.as_str())
                    .push_bind(*timestamp)
                    .push("'doc'")
                    .push_bind(doc.lifecycle.as_deref())
                    .push_bind(doc.lifecycle_changed_at);
            });
            qb.push(
                " ON CONFLICT(peer, doc_id) DO UPDATE SET \
                 remote_clock = excluded.remote_clock, \
                 inventory_kind = 'doc', \
                 lifecycle = excluded.lifecycle, \
                 lifecycle_changed_at = excluded.lifecycle_changed_at",
            );
            qb.build().execute(&mut *tx).await?;
        }

        tx.commit().await?;
        Ok(true)
    }

    pub async fn confirm_peer_doc_create(&self, peer: &str, doc_id: &str) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        let changed = sqlx::query(
            "UPDATE peer_clocks SET pending_create = FALSE \
             WHERE peer = $1 AND doc_id = $2 AND pending_create = TRUE",
        )
        .bind(peer)
        .bind(doc_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed > 0 {
            sqlx::query(
                "INSERT INTO peer_clocks (peer, doc_id, cache_token) \
                 SELECT $1, space_id, 1 FROM meta WHERE TRUE \
                 ON CONFLICT(peer, doc_id) DO UPDATE SET cache_token = cache_token + 1",
            )
            .bind(peer)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn clear_clocks(&self) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "DELETE FROM peer_clocks WHERE inventory_kind IS NULL \
             AND pending_create = FALSE AND inventory_ready = FALSE AND cache_token = 0",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE peer_clocks SET \
               remote_clock = CASE WHEN inventory_kind IS NULL THEN 0 ELSE remote_clock END, \
               pulled_remote_clock = 0, pushed_clock = 0, cache_token = cache_token + 1 \
             WHERE inventory_kind IS NULL \
                OR inventory_kind NOT IN ('receipt_watermark', 'revoked_quarantine', 'tombstone')",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
    /// Persist inbound `PeerSyncEvent` document updates and advance `remote_clock` and
    /// `pulled_remote_clock` of each document in one `BEGIN IMMEDIATE` transaction. Updates take
    /// `local_now_ms`. The clocks take the newest server `timestamp_ms` of each document, also for
    /// empty updates and deleted documents. The clocks are compared in Rust, because legacy rows
    /// can hold RFC 3339 text that sorts before `sqlx` text in SQL.
    pub async fn persist_inbound_sync_events(
        &self,
        peer: &str,
        scope: &AccountScope,
        workspace_id: &str,
        events: &[PeerSyncEvent],
        local_now_ms: i64,
    ) -> StoreResult<Vec<(String, NaiveDateTime)>> {
        let mut inbound = Vec::new();
        for event in events {
            let (address, updates, timestamp_ms) = match event {
                PeerSyncEvent::Loaded {
                    address,
                    diff,
                    timestamp_ms,
                } => (
                    address,
                    std::slice::from_ref(&diff.update_v1),
                    *timestamp_ms,
                ),
                PeerSyncEvent::Updated {
                    address,
                    updates_v1,
                    timestamp_ms,
                } => (address, updates_v1.as_slice(), *timestamp_ms),
                _ => continue,
            };
            if let Some(doc_id) = address.workspace_storage_key(scope, workspace_id) {
                inbound.push((doc_id, updates, timestamp_ms));
            }
        }
        if inbound.is_empty() {
            return Ok(Vec::new());
        }
        let mut remote_clocks: BTreeMap<&str, i64> = BTreeMap::new();
        let mut stamped: Vec<(&str, &[u8], i64)> = Vec::new();
        for (doc_id, updates, timestamp_ms) in &inbound {
            let ts = remote_clocks
                .entry(doc_id.as_str())
                .or_insert(*timestamp_ms);
            *ts = (*ts).max(*timestamp_ms);
            stamped.extend(
                updates
                    .iter()
                    .filter(|u| !super::doc::is_empty_update(u))
                    .map(|u| (doc_id.as_str(), u.as_slice(), local_now_ms)),
            );
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let persisted = if stamped.is_empty() {
            Vec::new()
        } else {
            Self::apply_updates_on_tx(&mut tx, &stamped, None).await?
        };
        advance_peer_remote_clocks_on_tx(&mut tx, peer, &remote_clocks).await?;
        tx.commit().await?;
        Ok(persisted
            .into_iter()
            .flatten()
            .map(|row| (row.doc_id, row.timestamp))
            .collect())
    }
}

/// Raise `remote_clock` and `pulled_remote_clock` of `peer` to each incoming clock. Each column
/// keeps the later of its value and the incoming clock. Rows that do not change are not written,
/// and other columns are not touched. One document uses static statements. A batch reads with
/// statements of at most 451 bound values and writes with statements of at most 800.
pub(super) async fn advance_peer_remote_clocks_on_tx(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    peer: &str,
    remote_clocks: &BTreeMap<&str, i64>,
) -> StoreResult<()> {
    // The new clocks of a row, or `None` when the row is already at or after `ms`.
    let next = |ms: i64, current: Option<&(NaiveDateTime, NaiveDateTime)>| {
        let incoming = millis_to_naive_utc(ms);
        match current {
            None => Some((incoming, incoming)),
            Some(&(remote, pulled)) if incoming > remote || incoming > pulled => {
                Some((remote.max(incoming), pulled.max(incoming)))
            }
            Some(_) => None,
        }
    };
    if let (1, Some((&doc_id, &ms))) = (remote_clocks.len(), remote_clocks.first_key_value()) {
        let current = sqlx::query(
            "SELECT remote_clock, pulled_remote_clock FROM peer_clocks \
             WHERE peer = $1 AND doc_id = $2",
        )
        .bind(peer)
        .bind(doc_id)
        .fetch_optional(&mut **tx)
        .await?
        .map(|row| {
            Ok::<_, sqlx::Error>((
                decode_sqlite_timestamp(&row, 0)?,
                decode_sqlite_timestamp(&row, 1)?,
            ))
        })
        .transpose()?;
        let Some((remote, pulled)) = next(ms, current.as_ref()) else {
            return Ok(());
        };
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, remote_clock, pulled_remote_clock) \
             VALUES ($1, $2, $3, $4) ON CONFLICT(peer, doc_id) DO UPDATE SET \
             remote_clock = excluded.remote_clock, pulled_remote_clock = excluded.pulled_remote_clock",
        )
        .bind(peer)
        .bind(doc_id)
        .bind(remote)
        .bind(pulled)
        .execute(&mut **tx)
        .await?;
        return Ok(());
    }

    let doc_ids: Vec<&str> = remote_clocks.keys().copied().collect();
    let mut current: HashMap<&str, (NaiveDateTime, NaiveDateTime)> = HashMap::new();
    for chunk in doc_ids.chunks(450) {
        let mut qb = QueryBuilder::new(
            "SELECT doc_id, remote_clock, pulled_remote_clock FROM peer_clocks WHERE peer = ",
        );
        qb.push_bind(peer).push(" AND doc_id IN (");
        let mut list = qb.separated(", ");
        for doc_id in chunk {
            list.push_bind(*doc_id);
        }
        qb.push(")");
        for row in qb.build().fetch_all(&mut **tx).await? {
            if let Some((&doc_id, _)) = remote_clocks.get_key_value(row.try_get::<&str, _>(0)?) {
                current.insert(
                    doc_id,
                    (
                        decode_sqlite_timestamp(&row, 1)?,
                        decode_sqlite_timestamp(&row, 2)?,
                    ),
                );
            }
        }
    }
    let writes: Vec<(&str, (NaiveDateTime, NaiveDateTime))> = remote_clocks
        .iter()
        .filter_map(|(&doc_id, &ms)| Some((doc_id, next(ms, current.get(doc_id))?)))
        .collect();
    for chunk in writes.chunks(200) {
        let mut qb = QueryBuilder::new(
            "INSERT INTO peer_clocks (peer, doc_id, remote_clock, pulled_remote_clock) ",
        );
        qb.push_values(chunk, |mut row, &(doc_id, (remote, pulled))| {
            row.push_bind(peer)
                .push_bind(doc_id)
                .push_bind(remote)
                .push_bind(pulled);
        });
        qb.push(
            " ON CONFLICT(peer, doc_id) DO UPDATE SET remote_clock = excluded.remote_clock, \
             pulled_remote_clock = excluded.pulled_remote_clock",
        );
        qb.build().execute(&mut **tx).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn peer_clocks_and_workspace_inventory_lifecycle() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        storage.set_space_id("ws-root").await.unwrap();

        storage
            .push_update_with_peer("doc-new", [0u8, 0u8], Some("acct-1"), 10_000)
            .await
            .unwrap();
        let initial = storage
            .get_peer_workspace_state("acct-1", "ws-root")
            .await
            .unwrap();
        assert!(!initial.ready);
        assert_eq!(initial.cache_token, 1);
        assert_eq!(initial.docs.len(), 1);
        assert!(initial.docs[0].pending_create);

        let installed = storage
            .install_peer_workspace_state(
                "acct-1",
                "ws-root",
                initial.cache_token,
                &[WorkspaceDocInventory {
                    doc_id: "doc-remote".into(),
                    timestamp: 20_000,
                    lifecycle: Some("trashed".into()),
                    lifecycle_changed_at: Some(21_000),
                    pending_create: false,
                }],
                &HashMap::from([("db$folders".to_string(), 19_000)]),
            )
            .await
            .unwrap();
        assert!(installed);

        let after = storage
            .get_peer_workspace_state("acct-1", "ws-root")
            .await
            .unwrap();
        assert!(after.ready);
        assert_eq!(after.docs.len(), 2);
        assert_eq!(after.clocks.get("db$folders"), Some(&19_000));

        storage
            .confirm_peer_doc_create("acct-1", "doc-new")
            .await
            .unwrap();
        let confirmed = storage
            .get_peer_workspace_state("acct-1", "ws-root")
            .await
            .unwrap();
        assert_eq!(confirmed.docs.len(), 1);
        assert_eq!(confirmed.docs[0].doc_id, "doc-remote");

        storage.clear_clocks().await.unwrap();
        let cleared = storage
            .get_peer_workspace_state("acct-1", "ws-root")
            .await
            .unwrap();
        assert_eq!(cleared.docs.len(), 1);
    }

    #[tokio::test]
    async fn install_peer_workspace_state_writes_every_chunk_and_keeps_the_newer_remote_clock() {
        // (reserved clocks, documents): none, one chunk, and more than one chunk of each.
        for (clock_count, doc_count) in [(0, 0), (3, 2), (600, 400)] {
            let storage = SqliteDocStorage::new(":memory:");
            storage.connect().await.unwrap();
            // A newer remote clock that the install must keep, and a document in both lists.
            storage
                .set_peer_remote_clock("acct-1", "c-0", millis_to_naive_utc(90_000))
                .await
                .unwrap();
            let clocks: HashMap<String, i64> = (0..clock_count)
                .map(|i| (format!("c-{i}"), 10_000 + i as i64))
                .chain((doc_count > 0).then(|| ("d-0".to_string(), 1_000)))
                .collect();
            let mut docs: Vec<WorkspaceDocInventory> = (0..doc_count)
                .map(|i| WorkspaceDocInventory {
                    doc_id: format!("d-{i}"),
                    timestamp: 20_000 + i as i64,
                    lifecycle: (i % 2 == 0).then(|| "trashed".to_string()),
                    lifecycle_changed_at: (i % 2 == 0).then_some(21_000),
                    pending_create: false,
                })
                .collect();
            if doc_count > 0 {
                // A second entry of one document: the newer clock and the last lifecycle stay.
                docs.push(WorkspaceDocInventory {
                    doc_id: "d-0".into(),
                    timestamp: 5_000,
                    lifecycle: None,
                    lifecycle_changed_at: None,
                    pending_create: false,
                });
            }
            let token = storage
                .get_peer_workspace_state("acct-1", "ws-root")
                .await
                .unwrap()
                .cache_token;
            assert!(
                storage
                    .install_peer_workspace_state("acct-1", "ws-root", token, &docs, &clocks)
                    .await
                    .unwrap()
            );

            let state = storage
                .get_peer_workspace_state("acct-1", "ws-root")
                .await
                .unwrap();
            assert!(state.ready);
            assert_eq!(state.clocks.len(), clock_count, "{clock_count}");
            assert_eq!(state.docs.len(), doc_count, "{doc_count}");
            for i in 0..clock_count {
                let expected = if i == 0 { 90_000 } else { 10_000 + i as i64 };
                assert_eq!(state.clocks.get(&format!("c-{i}")), Some(&expected));
            }
            for doc in &state.docs {
                let i: i64 = doc.doc_id[2..].parse().unwrap();
                assert_eq!(doc.timestamp, 20_000 + i, "{}", doc.doc_id);
                let trashed = i % 2 == 0 && i != 0;
                assert_eq!(doc.lifecycle.is_some(), trashed, "{}", doc.doc_id);
                assert_eq!(
                    doc.lifecycle_changed_at.is_some(),
                    trashed,
                    "{}",
                    doc.doc_id
                );
            }
        }
    }

    #[tokio::test]
    async fn persist_inbound_sync_events_updates_doc_and_peer_remote_clocks() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        let mut ws = crate::workspace_db::WorkspaceDb::new("ws-sync", "u1", 1);
        let init = ws.initialize_meta().unwrap().unwrap();
        let scope = AccountScope {
            origin: crate::CanonicalOrigin::parse("https://example.com").unwrap(),
            user_id: "u1".into(),
        };
        let events = [PeerSyncEvent::Loaded {
            address: crate::DocAddress {
                scope: scope.clone(),
                route: crate::DocRoute::Workspace {
                    id: "ws-sync".into(),
                    resource: crate::WorkspaceResource::Root,
                },
            },
            diff: crate::DocDiff {
                update_v1: init,
                state_vector_v1: Vec::new(),
            },
            timestamp_ms: 42_000,
        }];
        let persisted = storage
            .persist_inbound_sync_events("cloud", &scope, "ws-sync", &events, 50_000)
            .await
            .unwrap();
        assert_eq!(persisted.len(), 1);
        let remote = storage
            .get_peer_remote_clock("cloud", "ws-sync")
            .await
            .unwrap()
            .unwrap();
        let pulled = storage
            .get_peer_pulled_remote_clock("cloud", "ws-sync")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(naive_utc_to_millis(remote.timestamp), 42_000);
        assert_eq!(naive_utc_to_millis(pulled.timestamp), 42_000);
    }

    fn sync_scope() -> AccountScope {
        AccountScope {
            origin: crate::CanonicalOrigin::parse("https://example.com").unwrap(),
            user_id: "u1".into(),
        }
    }

    /// An `Updated` event, or a `Loaded` event when `updates` has one item.
    fn page_event(workspace: &str, doc_id: &str, updates: &[&[u8]], ts: i64) -> PeerSyncEvent {
        let address = crate::DocAddress {
            scope: sync_scope(),
            route: crate::DocRoute::Workspace {
                id: workspace.into(),
                resource: crate::WorkspaceResource::Page(doc_id.into()),
            },
        };
        match updates {
            [update] => PeerSyncEvent::Loaded {
                address,
                diff: crate::DocDiff {
                    update_v1: update.to_vec(),
                    state_vector_v1: Vec::new(),
                },
                timestamp_ms: ts,
            },
            _ => PeerSyncEvent::Updated {
                address,
                updates_v1: updates.iter().map(|u| u.to_vec()).collect(),
                timestamp_ms: ts,
            },
        }
    }

    async fn dump_sync_tables(storage: &SqliteDocStorage) -> Vec<String> {
        let mut dump = Vec::new();
        for sql in [
            "SELECT quote(doc_id) || '|' || quote(data) || '|' || quote(created_at) FROM updates \
             ORDER BY doc_id, created_at, data",
            "SELECT quote(doc_id) || '|' || quote(timestamp) FROM clocks ORDER BY doc_id",
            "SELECT quote(peer) || '|' || quote(doc_id) || '|' || quote(remote_clock) || '|' || \
             quote(pulled_remote_clock) || '|' || quote(pushed_clock) || '|' || \
             quote(inventory_kind) || '|' || quote(lifecycle) || '|' || \
             quote(lifecycle_changed_at) || '|' || quote(pending_create) || '|' || \
             quote(inventory_ready) || '|' || quote(cache_token) \
             FROM peer_clocks ORDER BY peer, doc_id",
        ] {
            for row in sqlx::query(sql).fetch_all(&storage.pool).await.unwrap() {
                dump.push(row.try_get::<String, _>(0).unwrap());
            }
        }
        dump
    }

    #[tokio::test]
    async fn persist_inbound_sync_events_raises_legacy_text_and_integer_clocks_per_column() {
        // (doc, remote_clock, pulled_remote_clock, remote_clock after, pulled_remote_clock after).
        // The incoming clock is 02:00. Legacy RFC 3339 text sorts before `sqlx` text in SQL.
        let cases: [(&str, &str, &str, &str, &str); 6] = [
            (
                "d-rfc",
                "'2026-12-10T01:00:00.000Z'",
                "'2026-12-10T01:00:00.000Z'",
                "'2026-12-10 02:00:00'",
                "'2026-12-10 02:00:00'",
            ),
            (
                "d-zero",
                "0",
                "0",
                "'2026-12-10 02:00:00'",
                "'2026-12-10 02:00:00'",
            ),
            (
                "d-split",
                "'2026-12-10T03:00:00.000Z'",
                "'2026-12-10 01:00:00'",
                "'2026-12-10 03:00:00'",
                "'2026-12-10 02:00:00'",
            ),
            (
                "d-ahead",
                "'2026-12-10T03:00:00.000Z'",
                "'2026-12-10T03:00:00.000Z'",
                "'2026-12-10T03:00:00.000Z'",
                "'2026-12-10T03:00:00.000Z'",
            ),
            (
                "d-equal",
                "'2026-12-10 02:00:00'",
                "'2026-12-10T02:00:00Z'",
                "'2026-12-10 02:00:00'",
                "'2026-12-10T02:00:00Z'",
            ),
            (
                "d-new",
                "",
                "",
                "'2026-12-10 02:00:00'",
                "'2026-12-10 02:00:00'",
            ),
        ];
        let incoming = chrono::NaiveDate::from_ymd_opt(2026, 12, 10)
            .unwrap()
            .and_hms_opt(2, 0, 0)
            .unwrap();
        let incoming_ms = naive_utc_to_millis(incoming);
        // Each case alone (static statements), then all cases in one batch.
        let runs: Vec<Vec<usize>> = (0..cases.len())
            .map(|i| vec![i])
            .chain([(0..cases.len()).collect()])
            .collect();
        for run in runs {
            let storage = SqliteDocStorage::new(":memory:");
            storage.connect().await.unwrap();
            for &(doc, remote, pulled, ..) in &cases {
                if remote.is_empty() {
                    continue;
                }
                // `0` is stored as an integer, the other values as text.
                sqlx::query(
                    "INSERT INTO peer_clocks (peer, doc_id, remote_clock, pulled_remote_clock, \
                     pushed_clock, inventory_kind, cache_token) VALUES ('cloud', $1, \
                     CASE WHEN $2 = '0' THEN 0 ELSE $2 END, CASE WHEN $3 = '0' THEN 0 ELSE $3 END, \
                     '2026-12-10T00:30:00.000Z', 'doc', 7)",
                )
                .bind(doc)
                .bind(remote.trim_matches('\''))
                .bind(pulled.trim_matches('\''))
                .execute(&storage.pool)
                .await
                .unwrap();
            }
            let events: Vec<PeerSyncEvent> = run
                .iter()
                .map(|&i| page_event("ws", cases[i].0, &[&[0, 0]], incoming_ms))
                .collect();
            let persisted = storage
                .persist_inbound_sync_events("cloud", &sync_scope(), "ws", &events, 9_000)
                .await
                .unwrap();
            assert!(persisted.is_empty(), "{run:?}");
            for &i in &run {
                let (doc, remote, _, want_remote, want_pulled) = cases[i];
                let other = if remote.is_empty() {
                    "0|NULL|0"
                } else {
                    "'2026-12-10T00:30:00.000Z'|'doc'|7"
                };
                let row = sqlx::query(
                    "SELECT quote(remote_clock) || '|' || quote(pulled_remote_clock) || '|' || \
                     quote(pushed_clock) || '|' || quote(inventory_kind) || '|' || \
                     cache_token FROM peer_clocks WHERE peer = 'cloud' AND doc_id = ?",
                )
                .bind(doc)
                .fetch_one(&storage.pool)
                .await
                .unwrap();
                assert_eq!(
                    row.try_get::<String, _>(0).unwrap(),
                    format!("{want_remote}|{want_pulled}|{other}"),
                    "{doc} in {run:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn persist_inbound_sync_events_matches_per_doc_reference_across_chunks() {
        let tombstone = crate::sqlite::doc::LOCAL_DELETED_DOC_PEER;
        for docs in [0usize, 1, 201, 260, 451] {
            let ids: Vec<String> = (0..docs).map(|i| format!("p-{i:03}")).collect();
            let payload: Vec<Vec<u8>> = (0..docs).map(|i| vec![1, (i % 251) as u8, 7]).collect();
            let mut events = Vec::new();
            for (i, id) in ids.iter().enumerate() {
                let ts = 100_000 + i as i64;
                let update: &[u8] = &payload[i];
                match i % 5 {
                    // An empty update still raises the clocks.
                    0 => events.push(page_event("ws", id, &[&[0, 0]], ts)),
                    // Two updates, then an older event: the newest timestamp wins.
                    1 => {
                        events.push(page_event("ws", id, &[update, &[], update], ts));
                        events.push(page_event("ws", id, &[update], ts - 50_000));
                    }
                    _ => events.push(page_event("ws", id, &[update], ts)),
                }
            }
            // Another workspace is skipped.
            events.push(page_event("ws-other", "p-x", &[&[9]], 1));
            events.push(PeerSyncEvent::Ready);

            let mut dumps = Vec::new();
            for reference in [true, false] {
                let storage = SqliteDocStorage::new(":memory:");
                storage.connect().await.unwrap();
                for (i, id) in ids.iter().enumerate() {
                    let clock = |ms: i64| millis_to_naive_utc(100_000 + i as i64 + ms);
                    match i % 7 {
                        // Ahead in both columns, or only in `remote_clock`.
                        2 => {
                            storage
                                .set_peer_remote_clock("cloud", id, clock(5))
                                .await
                                .unwrap();
                            storage
                                .set_peer_pulled_remote_clock("cloud", id, clock(5))
                                .await
                                .unwrap();
                        }
                        3 => storage
                            .set_peer_remote_clock("cloud", id, clock(5))
                            .await
                            .unwrap(),
                        4 => storage
                            .set_peer_pushed_clock("cloud", id, clock(-9))
                            .await
                            .unwrap(),
                        5 => {
                            sqlx::query("INSERT INTO peer_clocks (peer, doc_id) VALUES (?, ?)")
                                .bind(tombstone)
                                .bind(id)
                                .execute(&storage.pool)
                                .await
                                .unwrap();
                        }
                        6 => {
                            storage.push_update(id, [3u8, 3], 1_000).await.unwrap();
                        }
                        _ => {}
                    }
                }
                let persisted = if reference {
                    let mut batch = Vec::new();
                    let mut clocks: BTreeMap<String, i64> = BTreeMap::new();
                    for event in &events {
                        let (address, updates, ts) = match event {
                            PeerSyncEvent::Loaded {
                                address,
                                diff,
                                timestamp_ms,
                            } => (
                                address,
                                std::slice::from_ref(&diff.update_v1),
                                *timestamp_ms,
                            ),
                            PeerSyncEvent::Updated {
                                address,
                                updates_v1,
                                timestamp_ms,
                            } => (address, updates_v1.as_slice(), *timestamp_ms),
                            _ => continue,
                        };
                        let Some(doc_id) = address.workspace_storage_key(&sync_scope(), "ws")
                        else {
                            continue;
                        };
                        let max = clocks.entry(doc_id.clone()).or_insert(ts);
                        *max = (*max).max(ts);
                        batch.extend(updates.iter().map(|u| {
                            crate::workspace_db::PendingDocUpdate {
                                doc_id: doc_id.clone(),
                                update: u.clone(),
                            }
                        }));
                    }
                    let persisted = storage
                        .push_updates_batch(&batch, None, 50_000)
                        .await
                        .unwrap();
                    for (doc_id, ms) in clocks {
                        let dt = millis_to_naive_utc(ms);
                        storage
                            .set_peer_remote_clock("cloud", &doc_id, dt)
                            .await
                            .unwrap();
                        storage
                            .set_peer_pulled_remote_clock("cloud", &doc_id, dt)
                            .await
                            .unwrap();
                    }
                    persisted
                } else {
                    storage
                        .persist_inbound_sync_events("cloud", &sync_scope(), "ws", &events, 50_000)
                        .await
                        .unwrap()
                };
                dumps.push((persisted, dump_sync_tables(&storage).await));
            }
            assert_eq!(dumps[0], dumps[1], "{docs} documents");
            // Three rows for each `i % 5 == 1`, none for empty updates and deleted documents.
            let rows: usize = (0..docs)
                .filter(|i| i % 7 != 5)
                .map(|i| [0, 3, 1, 1, 1][i % 5])
                .sum();
            assert_eq!(dumps[1].0.len(), rows, "{docs} documents");
        }
    }

    #[tokio::test]
    async fn list_unpushed_doc_clocks_left_join_matches_missing_zero_equal_and_ms_boundaries() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();

        storage
            .push_update("doc-a-no-peer", [1u8, 2u8], 10_000)
            .await
            .unwrap();
        storage
            .push_update("doc-b-zero-pushed", [1u8, 2u8], 10_005)
            .await
            .unwrap();
        storage
            .push_update("doc-c-equal", [1u8, 2u8], 10_010)
            .await
            .unwrap();
        storage
            .push_update("doc-d-plus-1ms", [1u8, 2u8], 10_011)
            .await
            .unwrap();
        storage
            .push_update("doc-e-behind", [1u8, 2u8], 10_000)
            .await
            .unwrap();

        // Default zero sentinel pushed_clock row for doc-b-zero-pushed.
        sqlx::query("INSERT INTO peer_clocks (peer, doc_id) VALUES (?, ?)")
            .bind("cloud")
            .bind("doc-b-zero-pushed")
            .execute(&storage.pool)
            .await
            .unwrap();
        // Equal pushed_clock -> excluded.
        storage
            .set_peer_pushed_clock("cloud", "doc-c-equal", millis_to_naive_utc(10_010))
            .await
            .unwrap();
        // 1 ms older pushed_clock -> included.
        storage
            .set_peer_pushed_clock("cloud", "doc-d-plus-1ms", millis_to_naive_utc(10_010))
            .await
            .unwrap();
        // Newer pushed_clock -> excluded.
        storage
            .set_peer_pushed_clock("cloud", "doc-e-behind", millis_to_naive_utc(20_000))
            .await
            .unwrap();
        // Another peer's pushed_clock must not hide unpushed state for "cloud".
        storage
            .set_peer_pushed_clock("other-peer", "doc-a-no-peer", millis_to_naive_utc(99_000))
            .await
            .unwrap();

        let unpushed = storage.list_unpushed_doc_clocks("cloud").await.unwrap();
        assert_eq!(
            unpushed,
            vec![
                ("doc-a-no-peer".to_string(), 10_000),
                ("doc-b-zero-pushed".to_string(), 10_005),
                ("doc-d-plus-1ms".to_string(), 10_011),
            ]
        );
        assert_eq!(
            storage.list_unpushed_doc_ids("cloud").await.unwrap(),
            vec![
                "doc-a-no-peer".to_string(),
                "doc-b-zero-pushed".to_string(),
                "doc-d-plus-1ms".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn peer_clock_setters_and_inventory_compare_rfc3339_and_space_timestamps_chronologically()
    {
        let base = chrono::NaiveDate::from_ymd_opt(2026, 12, 10)
            .unwrap()
            .and_hms_milli_opt(2, 0, 0, 500)
            .unwrap();
        let base_ms = naive_utc_to_millis(base);
        // (case, stored SQL text, incoming ms, expected ms after advance)
        let cases: [(&str, &str, i64, i64); 5] = [
            (
                "older rfc3339 T vs newer space",
                "2026-12-10T01:00:00.000Z",
                base_ms,
                base_ms,
            ),
            (
                "same second older subsec rfc3339 T vs newer subsec space",
                "2026-12-10T02:00:00.123Z",
                base_ms,
                base_ms,
            ),
            (
                "same second exact equal rfc3339 T vs space",
                "2026-12-10T02:00:00.500Z",
                base_ms,
                base_ms,
            ),
            (
                "newer rfc3339 T kept over older space",
                "2026-12-10T03:00:00.000Z",
                base_ms,
                naive_utc_to_millis(
                    chrono::NaiveDate::from_ymd_opt(2026, 12, 10)
                        .unwrap()
                        .and_hms_opt(3, 0, 0)
                        .unwrap(),
                ),
            ),
            (
                "rfc3339 offset earlier than utc incoming",
                "2026-12-10T03:00:00+02:00",
                base_ms,
                base_ms,
            ),
        ];

        for (name, stored, incoming_ms, expected_ms) in cases {
            let storage = SqliteDocStorage::new(":memory:");
            storage.connect().await.unwrap();
            sqlx::query(
                "INSERT INTO peer_clocks (peer, doc_id, remote_clock, pulled_remote_clock, \
                 pushed_clock) VALUES ('cloud', 'doc-1', $1, $1, $1)",
            )
            .bind(stored)
            .execute(&storage.pool)
            .await
            .unwrap();

            let incoming = millis_to_naive_utc(incoming_ms);
            storage
                .set_peer_remote_clock("cloud", "doc-1", incoming)
                .await
                .unwrap();
            storage
                .set_peer_pulled_remote_clock("cloud", "doc-1", incoming)
                .await
                .unwrap();
            storage
                .set_peer_pushed_clock("cloud", "doc-1", incoming)
                .await
                .unwrap();

            assert_eq!(
                naive_utc_to_millis(
                    storage
                        .get_peer_remote_clock("cloud", "doc-1")
                        .await
                        .unwrap()
                        .unwrap()
                        .timestamp
                ),
                expected_ms,
                "remote_clock: {name}"
            );
            assert_eq!(
                naive_utc_to_millis(
                    storage
                        .get_peer_pulled_remote_clock("cloud", "doc-1")
                        .await
                        .unwrap()
                        .unwrap()
                        .timestamp
                ),
                expected_ms,
                "pulled_remote_clock: {name}"
            );
            assert_eq!(
                naive_utc_to_millis(
                    storage
                        .get_peer_pushed_clock("cloud", "doc-1")
                        .await
                        .unwrap()
                        .unwrap()
                        .timestamp
                ),
                expected_ms,
                "pushed_clock: {name}"
            );

            // Also verify install_peer_workspace_state on both reserved clocks and docs.
            let inv_storage = SqliteDocStorage::new(":memory:");
            inv_storage.connect().await.unwrap();
            for doc in ["res-1", "doc-1"] {
                sqlx::query(
                    "INSERT INTO peer_clocks (peer, doc_id, remote_clock) VALUES ('cloud', $1, $2)",
                )
                .bind(doc)
                .bind(stored)
                .execute(&inv_storage.pool)
                .await
                .unwrap();
            }
            let token = inv_storage
                .get_peer_workspace_state("cloud", "ws-root")
                .await
                .unwrap()
                .cache_token;
            assert!(
                inv_storage
                    .install_peer_workspace_state(
                        "cloud",
                        "ws-root",
                        token,
                        &[WorkspaceDocInventory {
                            doc_id: "doc-1".into(),
                            timestamp: incoming_ms,
                            lifecycle: None,
                            lifecycle_changed_at: None,
                            pending_create: false,
                        }],
                        &HashMap::from([("res-1".to_string(), incoming_ms)]),
                    )
                    .await
                    .unwrap(),
                "install: {name}"
            );
            let state = inv_storage
                .get_peer_workspace_state("cloud", "ws-root")
                .await
                .unwrap();
            assert_eq!(
                state.clocks.get("res-1"),
                Some(&expected_ms),
                "reserved: {name}"
            );
            let doc = state.docs.iter().find(|d| d.doc_id == "doc-1").unwrap();
            assert_eq!(doc.timestamp, expected_ms, "doc: {name}");
        }

        // list_unpushed_doc_clocks must honor RFC 3339 timezone offset (+02:00 -> 01:00Z < 02:00Z).
        let unpushed_storage = SqliteDocStorage::new(":memory:");
        unpushed_storage.connect().await.unwrap();
        sqlx::query(
            "INSERT INTO clocks (doc_id, timestamp) VALUES ('off-1', '2026-12-10 02:00:00')",
        )
        .execute(&unpushed_storage.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, pushed_clock) \
             VALUES ('cloud', 'off-1', '2026-12-10T03:00:00+02:00')",
        )
        .execute(&unpushed_storage.pool)
        .await
        .unwrap();
        let unpushed = unpushed_storage
            .list_unpushed_doc_clocks("cloud")
            .await
            .unwrap();
        assert_eq!(unpushed.len(), 1);
        assert_eq!(unpushed[0].0, "off-1");
    }
}
