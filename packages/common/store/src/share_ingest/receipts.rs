//! Share-ingest sidecar receipt persistence, legacy table migration, per-key rollback,
//! and permanent-delete tombstone checks.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::{Connection, Row, SqliteConnection, sqlite::SqliteConnectOptions};

use super::{
    JsShareReceiptState, SHARE_IMPORT_RECEIPT_PROPERTY_ID, ShareIngestRequest,
    effective_attempt_id, parse_js_share_receipt, serialize_js_share_receipt,
    sqlite_exec::{append_doc_update_and_clock, pick_yjs_client_id, read_doc_updates},
};
use crate::{
    error::{StoreError, StoreResult},
    sqlite::millis_to_naive_utc,
    workspace_db::{WorkspaceDbTableName, YjsTableDoc},
};

pub(super) const BUSY_TIMEOUT_MS: u64 = 5_000;
pub(super) const PENDING_REMOTE_DELETE_PEER: &str = "__pending_remote_delete__";
pub(super) const LOCAL_DELETED_DOC_PEER: &str = "__deleted_doc__";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ShareReceiptEntry {
    pub(super) doc_id: String,
    pub(super) committed_at: i64,
    /// Import attempt of the share. Receipt files written before this field have none.
    #[serde(default)]
    pub(super) attempt_id: String,
    /// `true` for a legacy-table receipt of a document that was permanently deleted before the
    /// migration. Such a receipt has no witness, because a witness would recreate the metadata
    /// row of the deleted document.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) legacy_migrated: bool,
}

pub(super) type ShareReceipts = BTreeMap<String, ShareReceiptEntry>;

/// One sidecar key that a locked share-ingest transaction wrote, with the entry it replaced.
pub(super) struct ReceiptRollback {
    pub(super) share_id: String,
    pub(super) attempt_id: String,
    pub(super) previous: Option<ShareReceiptEntry>,
}

/// Ends the transaction of a failed `COMMIT` and restores the sidecar keys that it wrote.
///
/// SQLite can end the transaction and release the write lock while `COMMIT` fails (for example
/// on `SQLITE_IOERR_WRITE`), so another writer can commit receipts in the meantime. Thus the
/// sidecar is read again under a new `BEGIN IMMEDIATE` lock, and a key is restored only when it
/// still holds this attempt and its import is not committed. If the lock is not available, the
/// sidecar stays as it is: readers ignore a receipt whose import is not committed.
pub(super) async fn rollback_and_restore_receipts(
    conn: &mut SqliteConnection,
    sidecar_path: &Path,
    rollbacks: Vec<ReceiptRollback>,
) {
    let _ = sqlx::query("ROLLBACK;").execute(&mut *conn).await;
    if rollbacks.is_empty()
        || sqlx::query("BEGIN IMMEDIATE;")
            .execute(&mut *conn)
            .await
            .is_err()
    {
        return;
    }
    let _ = restore_uncommitted_receipts(conn, sidecar_path, rollbacks).await;
    let _ = sqlx::query("ROLLBACK;").execute(&mut *conn).await;
}

async fn restore_uncommitted_receipts(
    conn: &mut SqliteConnection,
    sidecar_path: &Path,
    rollbacks: Vec<ReceiptRollback>,
) -> StoreResult<()> {
    let mut receipts = load_share_receipts(sidecar_path)?;
    let mut changed = false;
    // Restore in reverse write order, so that a key written twice gets its first previous entry.
    for rollback in rollbacks.into_iter().rev() {
        let Some(current) = receipts.get(&rollback.share_id) else {
            continue;
        };
        if current.attempt_id != rollback.attempt_id
            || share_receipt_committed(conn, current, Some(&rollback.attempt_id)).await?
        {
            continue;
        }
        match rollback.previous {
            Some(entry) => receipts.insert(rollback.share_id, entry),
            None => receipts.remove(&rollback.share_id),
        };
        changed = true;
    }
    if changed {
        save_share_receipts_atomic(sidecar_path, &receipts)?;
    }
    Ok(())
}

pub(super) fn receipts_sidecar_path(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(".share-receipts.json");
    PathBuf::from(os)
}

pub(super) fn load_share_receipts(sidecar_path: &Path) -> StoreResult<ShareReceipts> {
    if !sidecar_path.is_file() {
        return Ok(BTreeMap::new());
    }
    let bytes = std::fs::read(sidecar_path)
        .map_err(|e| StoreError::InvalidProtocol(format!("reading share receipts sidecar: {e}")))?;
    if bytes.is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| StoreError::InvalidProtocol(format!("parsing share receipts sidecar: {e}")))
}

static SIDECAR_TMP_NONCE: AtomicU64 = AtomicU64::new(0);

pub(super) fn save_share_receipts_atomic(
    sidecar_path: &Path,
    receipts: &ShareReceipts,
) -> StoreResult<()> {
    let payload = serde_json::to_vec(receipts)?;
    let nonce = SIDECAR_TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = sidecar_path.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{nonce}.tmp", std::process::id()));
    let tmp_path = PathBuf::from(tmp_os);
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(StoreError::InvalidProtocol(format!(
            "writing share receipts sidecar temp: {err}"
        )));
    }
    std::fs::rename(&tmp_path, sidecar_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        StoreError::InvalidProtocol(format!("renaming share receipts sidecar: {e}"))
    })
}

pub(super) async fn load_share_properties(
    conn: &mut SqliteConnection,
    client_id: u64,
) -> StoreResult<YjsTableDoc> {
    let table = WorkspaceDbTableName::DocProperties;
    let id = table.local_doc_id();
    let mut doc = YjsTableDoc::new(
        &id,
        table.primary_key_field(),
        table.known_fields(),
        client_id,
    );
    let (snapshot, updates) = read_doc_updates(conn, &id).await?;
    for bin in snapshot.iter().chain(&updates) {
        doc.apply_update_v1(bin)?;
    }
    Ok(doc)
}

pub(super) async fn share_receipt_committed(
    conn: &mut SqliteConnection,
    entry: &ShareReceiptEntry,
    request_attempt: Option<&str>,
) -> StoreResult<bool> {
    let table = load_share_properties(conn, 1).await?;
    let receipt = table
        .get_raw_row(&entry.doc_id)
        .and_then(|row| row.get(SHARE_IMPORT_RECEIPT_PROPERTY_ID).cloned());
    let expected_attempt = Some(entry.attempt_id.as_str())
        .filter(|attempt| !attempt.is_empty())
        .or(request_attempt);
    match receipt {
        None if entry.legacy_migrated => Ok(is_doc_permanently_deleted(conn, &entry.doc_id)
            .await?
            && expected_attempt.is_none_or(|expected| entry.attempt_id == expected)),
        None => Ok(false),
        Some(raw) => {
            Ok(raw
                .as_str()
                .and_then(parse_js_share_receipt)
                .is_some_and(|(attempt, state)| {
                    state == JsShareReceiptState::Committed
                        && expected_attempt.is_none_or(|expected| attempt == expected)
                }))
        }
    }
}

pub(super) async fn write_share_witness(
    conn: &mut SqliteConnection,
    dp_table: &mut YjsTableDoc,
    doc_id: &str,
    attempt_id: &str,
    now_ms: i64,
) -> StoreResult<()> {
    let receipt_json = serialize_js_share_receipt(attempt_id, JsShareReceiptState::Committed);
    let dp_delta = if dp_table.get_raw_row(doc_id).is_some() && !dp_table.is_soft_deleted(doc_id)? {
        dp_table
            .patch_row_fields(
                doc_id,
                &[(
                    SHARE_IMPORT_RECEIPT_PROPERTY_ID,
                    Some(serde_json::Value::String(receipt_json)),
                )],
            )?
            .unwrap_or_default()
    } else {
        let mut row_obj = serde_json::Map::new();
        row_obj.insert("id".into(), serde_json::Value::String(doc_id.to_string()));
        row_obj.insert(
            "primaryMode".into(),
            serde_json::Value::String("page".into()),
        );
        row_obj.insert(
            SHARE_IMPORT_RECEIPT_PROPERTY_ID.into(),
            serde_json::Value::String(receipt_json),
        );
        dp_table.upsert_row(&serde_json::Value::Object(row_obj))?
    };
    append_doc_update_and_clock(
        conn,
        &WorkspaceDbTableName::DocProperties.local_doc_id(),
        &dp_delta,
        millis_to_naive_utc(now_ms),
    )
    .await
}

/// Migrate and drop any legacy `share_ingest_receipts` table inside the held write lock so
/// `<spaceId>.db` strictly conforms to the `0.27.5` `V2_IMPORT_SCHEMA_RULES` table whitelist.
///
/// Returns the sidecar keys that the migration wrote, which is empty when there is no legacy table.
pub(super) async fn migrate_legacy_receipts_if_present(
    conn: &mut SqliteConnection,
    req: &ShareIngestRequest,
    receipts: &mut ShareReceipts,
) -> StoreResult<Vec<ReceiptRollback>> {
    let legacy_exists = sqlx::query(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'share_ingest_receipts';",
    )
    .fetch_optional(&mut *conn)
    .await?
    .is_some();
    if !legacy_exists {
        return Ok(Vec::new());
    }

    let mut migrated = Vec::new();
    let rows = sqlx::query("SELECT share_id, doc_id, committed_at FROM share_ingest_receipts;")
        .fetch_all(&mut *conn)
        .await?;
    let mut properties = load_share_properties(conn, pick_yjs_client_id(req.client_id)).await?;
    for row in rows {
        let sid: String = row.try_get("share_id")?;
        let did: String = row.try_get("doc_id")?;
        let committed_at: i64 = row.try_get("committed_at")?;
        let attempt = if sid == req.share_id {
            effective_attempt_id(req)
        } else {
            &sid
        };
        let witness = properties
            .get_raw_row(&did)
            .and_then(|row| row.get(SHARE_IMPORT_RECEIPT_PROPERTY_ID).cloned());
        let mut legacy_migrated = false;
        let attempt_id = if let Some(witness) = witness {
            witness
                .as_str()
                .and_then(parse_js_share_receipt)
                .map(|(id, _)| id)
                .unwrap_or_default()
        } else if is_doc_permanently_deleted(conn, &did).await? {
            legacy_migrated = true;
            attempt.to_owned()
        } else {
            write_share_witness(conn, &mut properties, &did, attempt, committed_at).await?;
            attempt.to_owned()
        };
        let previous = receipts.insert(
            sid.clone(),
            ShareReceiptEntry {
                doc_id: did,
                committed_at,
                attempt_id: attempt_id.clone(),
                legacy_migrated,
            },
        );
        migrated.push(ReceiptRollback {
            share_id: sid,
            attempt_id,
            previous,
        });
    }
    sqlx::query("DROP TABLE IF EXISTS share_ingest_receipts;")
        .execute(&mut *conn)
        .await?;
    Ok(migrated)
}

/// Return `true` when `doc_id` carries either permanent-delete tombstone marker in `peer_clocks`.
pub(super) async fn is_doc_permanently_deleted(
    conn: &mut SqliteConnection,
    doc_id: &str,
) -> StoreResult<bool> {
    let deleted: bool = sqlx::query(
        "SELECT EXISTS(SELECT 1 FROM peer_clocks WHERE doc_id = $1 AND peer IN ($2, $3))",
    )
    .bind(doc_id)
    .bind(PENDING_REMOTE_DELETE_PEER)
    .bind(LOCAL_DELETED_DOC_PEER)
    .fetch_one(&mut *conn)
    .await?
    .try_get(0)?;
    Ok(deleted)
}

/// Returns `true` when `share_id` has a receipt in the sidecar receipt file whose import is
/// committed in SQLite (or a legacy `share_ingest_receipts` table on an unmigrated read-only DB).
pub async fn is_share_durably_committed(db_path: &Path, share_id: &str) -> StoreResult<bool> {
    let trimmed = share_id.trim();
    if trimmed.is_empty() || !db_path.is_file() {
        return Ok(false);
    }
    let sidecar = receipts_sidecar_path(db_path);
    let receipt = load_share_receipts(&sidecar)?.remove(trimmed);
    let opts = SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true)
        .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS));
    let mut conn = SqliteConnection::connect_with(&opts).await?;
    if let Some(existing) = receipt {
        let committed = share_receipt_committed(&mut conn, &existing, None).await;
        let _ = conn.close().await;
        return committed;
    }
    let table_exists = sqlx::query(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'share_ingest_receipts';",
    )
    .fetch_optional(&mut conn)
    .await?
    .is_some();
    if !table_exists {
        let _ = conn.close().await;
        return Ok(false);
    }
    let found = sqlx::query("SELECT 1 FROM share_ingest_receipts WHERE share_id = $1;")
        .bind(trimmed)
        .fetch_optional(&mut conn)
        .await?
        .is_some();
    let _ = conn.close().await;
    Ok(found)
}
