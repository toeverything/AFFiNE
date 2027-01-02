//! Atomic `BEGIN IMMEDIATE ... COMMIT` SQLite share-ingestion transaction.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use blocksuite_playground_doc::{
    read::{BlockNode, PageSnapshot},
    schema::BlockSpec,
    session::PageDocSession,
};
use sqlx::{
    Connection, Row, SqliteConnection,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};

use super::{
    JsShareReceiptState, SHARE_IMPORT_RECEIPT_PROPERTY_ID, ShareIngestAttachmentSpec,
    ShareIngestOutcome, ShareIngestRequest,
    author_blocks::author_share_blocks_idempotent,
    effective_attempt_id, parse_js_share_receipt,
    receipts::{
        BUSY_TIMEOUT_MS, ReceiptRollback, ShareReceiptEntry, is_doc_permanently_deleted,
        load_share_properties, load_share_receipts, migrate_legacy_receipts_if_present,
        receipts_sidecar_path, rollback_and_restore_receipts, save_share_receipts_atomic,
        share_receipt_committed, write_share_witness,
    },
    reconcile_share_titles, validate_share_request,
};
use crate::{
    error::{StoreError, StoreResult},
    sqlite::millis_to_naive_utc,
    workspace_db::{PageIdSource, WorkspaceRootDoc},
};

pub(super) fn pick_yjs_client_id(requested: u64) -> u64 {
    let masked = (requested & u64::from(u32::MAX)) as u32;
    if masked != 0 {
        return u64::from(masked);
    }
    let rnd = (blocksuite_playground_doc::random_client_id() & u64::from(u32::MAX)) as u32;
    u64::from(if rnd == 0 { 1 } else { rnd })
}

async fn commit_or_rollback_locked_tx(
    conn: &mut SqliteConnection,
    sidecar_path: &Path,
    tx_res: StoreResult<(ShareIngestOutcome, Vec<ReceiptRollback>)>,
    commit_db: impl AsyncFnOnce(&mut SqliteConnection) -> StoreResult<()>,
) -> StoreResult<ShareIngestOutcome> {
    match tx_res {
        Ok((outcome, rollbacks)) => match commit_db(conn).await {
            Ok(()) => Ok(outcome),
            Err(err) => {
                rollback_and_restore_receipts(conn, sidecar_path, rollbacks).await;
                Err(err)
            }
        },
        Err(err) => {
            let _ = sqlx::query("ROLLBACK;").execute(&mut *conn).await;
            Err(err)
        }
    }
}

pub async fn ingest_share_item_into_sqlite(
    db_path: &Path,
    workspace_id: &str,
    req: &ShareIngestRequest,
    blob_bytes: &[u8],
) -> StoreResult<ShareIngestOutcome> {
    let attachment_slices = validate_share_request(req, blob_bytes)?;
    let sidecar_path = receipts_sidecar_path(db_path);
    let opts = SqliteConnectOptions::new()
        .filename(db_path)
        .foreign_keys(true)
        .synchronous(SqliteSynchronous::Full)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS));
    let mut conn = SqliteConnection::connect_with(&opts).await?;

    sqlx::query("BEGIN IMMEDIATE;").execute(&mut conn).await?;

    let tx_res = run_locked_share_ingest_tx(
        &mut conn,
        &sidecar_path,
        workspace_id,
        req,
        &attachment_slices,
    )
    .await;

    let res = commit_or_rollback_locked_tx(&mut conn, &sidecar_path, tx_res, async |c| {
        sqlx::query("COMMIT;").execute(c).await?;
        Ok(())
    })
    .await;
    let _ = conn.close().await;
    res
}

/// Runs the share ingest under the held write lock and writes the sidecar receipts before
/// `COMMIT`. Returns the outcome and the sidecar keys to restore if `COMMIT` fails.
async fn run_locked_share_ingest_tx(
    conn: &mut SqliteConnection,
    sidecar_path: &Path,
    workspace_id: &str,
    req: &ShareIngestRequest,
    attachment_slices: &[(&ShareIngestAttachmentSpec, &[u8], String)],
) -> StoreResult<(ShareIngestOutcome, Vec<ReceiptRollback>)> {
    // Re-read the sidecar under SQLite's `BEGIN IMMEDIATE` exclusive write lock so concurrent
    // writers (for example a Share Extension and the main app) serialize their read-modify-write.
    // A receipt counts only when its import committed, so a crash between the sidecar write and
    // `COMMIT` leaves a stale receipt that readers ignore.
    let mut receipts = load_share_receipts(sidecar_path)?;
    let mut rollbacks = migrate_legacy_receipts_if_present(conn, req, &mut receipts).await?;

    let mut stale_prev = None;
    if let Some(existing) = receipts.get(&req.share_id).cloned() {
        if share_receipt_committed(conn, &existing, Some(effective_attempt_id(req))).await? {
            if !rollbacks.is_empty() {
                save_share_receipts_atomic(sidecar_path, &receipts)?;
            }
            return Ok((
                ShareIngestOutcome {
                    already_committed: true,
                    doc_id: existing.doc_id,
                    inserted_text: String::new(),
                    blob_keys: Vec::new(),
                },
                rollbacks,
            ));
        }
        // A receipt without its committed import is stale: its transaction never committed.
        stale_prev = receipts.remove(&req.share_id);
    }

    // Refuse any new write targeting a permanently deleted document (either tombstone marker)
    // before writing blobs, root metadata, doc properties, updates, or sidecar receipts.
    if is_doc_permanently_deleted(conn, &req.doc_id).await? {
        return Err(StoreError::DocNotFound(req.doc_id.clone()));
    }

    let outcome = run_share_ingest_tx(conn, workspace_id, req, attachment_slices).await?;
    let attempt_id = effective_attempt_id(req).to_string();
    let inserted_prev = receipts.insert(
        req.share_id.clone(),
        ShareReceiptEntry {
            doc_id: outcome.doc_id.clone(),
            committed_at: req.now_ms,
            attempt_id: attempt_id.clone(),
            legacy_migrated: false,
        },
    );
    rollbacks.push(ReceiptRollback {
        share_id: req.share_id.clone(),
        attempt_id,
        previous: stale_prev.or(inserted_prev),
    });
    save_share_receipts_atomic(sidecar_path, &receipts)?;
    Ok((outcome, rollbacks))
}

pub(super) async fn read_doc_updates(
    conn: &mut SqliteConnection,
    doc_id: &str,
) -> StoreResult<(Option<Vec<u8>>, Vec<Vec<u8>>)> {
    let snap_row = sqlx::query("SELECT data FROM snapshots WHERE doc_id = $1;")
        .bind(doc_id)
        .fetch_optional(&mut *conn)
        .await?;
    let snap = match snap_row {
        Some(r) => {
            let bin: Vec<u8> = r.try_get("data")?;
            (!bin.is_empty() && bin != [0, 0]).then_some(bin)
        }
        None => None,
    };
    let rows = sqlx::query("SELECT rowid, created_at, data FROM updates WHERE doc_id = $1;")
        .bind(doc_id)
        .fetch_all(&mut *conn)
        .await?;
    let mut keyed = Vec::with_capacity(rows.len());
    for r in rows {
        let bin: Vec<u8> = r.try_get("data")?;
        if !bin.is_empty() && bin != [0, 0] {
            let rowid: i64 = r.try_get(0)?;
            let ts = crate::sqlite::decode_sqlite_timestamp(&r, 1)?;
            keyed.push((ts, rowid, bin));
        }
    }
    keyed.sort_by_key(|(ts, rowid, _)| (*ts, *rowid));
    let updates = keyed.into_iter().map(|(_, _, bin)| bin).collect();
    Ok((snap, updates))
}

pub(super) async fn append_doc_update_and_clock(
    conn: &mut SqliteConnection,
    doc_id: &str,
    delta: &[u8],
    base_ts: chrono::NaiveDateTime,
) -> StoreResult<()> {
    if delta.is_empty() || delta == [0, 0] {
        return Ok(());
    }
    let existing_clock: Option<chrono::NaiveDateTime> =
        sqlx::query("SELECT timestamp FROM clocks WHERE doc_id = $1;")
            .bind(doc_id)
            .fetch_optional(&mut *conn)
            .await?
            .map(|row| crate::sqlite::decode_sqlite_timestamp(&row, "timestamp"))
            .transpose()?;
    let effective_ts = crate::sqlite::next_monotonic_clock(existing_clock, base_ts)?;

    sqlx::query("INSERT INTO updates (doc_id, data, created_at) VALUES ($1, $2, $3);")
        .bind(doc_id)
        .bind(delta)
        .bind(effective_ts)
        .execute(&mut *conn)
        .await?;

    sqlx::query(
        "INSERT INTO clocks (doc_id, timestamp) VALUES ($1, $2) \
         ON CONFLICT(doc_id) DO UPDATE SET timestamp = excluded.timestamp;",
    )
    .bind(doc_id)
    .bind(effective_ts)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

fn collect_existing_blocks(snap: &PageSnapshot) -> BTreeMap<String, (String, Option<String>)> {
    let mut map = BTreeMap::new();
    fn visit(
        node: &BlockNode,
        parent: Option<&str>,
        out: &mut BTreeMap<String, (String, Option<String>)>,
    ) {
        out.insert(
            node.id.clone(),
            (node.flavour.clone(), parent.map(str::to_string)),
        );
        for child in &node.children {
            visit(child, Some(&node.id), out);
        }
    }
    if let Some(ref root) = snap.root {
        visit(root, None, &mut map);
    }
    for det in &snap.detached {
        visit(det, None, &mut map);
    }
    map
}

pub(super) fn check_plan_block(
    existing: &BTreeMap<String, (String, Option<String>)>,
    block_id: &str,
    expected_flavour: &str,
    expected_parent: Option<&str>,
) -> StoreResult<bool> {
    let Some((flavour, parent)) = existing.get(block_id) else {
        return Ok(false);
    };
    if flavour != expected_flavour || parent.as_deref() != expected_parent {
        return Err(StoreError::InvalidProtocol(format!(
            "import-conflict: block {block_id:?} shape mismatch"
        )));
    }
    Ok(true)
}

async fn run_share_ingest_tx(
    conn: &mut SqliteConnection,
    workspace_id: &str,
    req: &ShareIngestRequest,
    attachment_slices: &[(&ShareIngestAttachmentSpec, &[u8], String)],
) -> StoreResult<ShareIngestOutcome> {
    let client_id = pick_yjs_client_id(req.client_id);
    let attempt_id = effective_attempt_id(req);
    let prefix = format!("share-{attempt_id}");

    // 1. Load `db$docProperties` to honor `0.27.5` `affine:share-import-receipt-v1`.
    let mut dp_table = load_share_properties(conn, client_id).await?;
    let (doc_snap, doc_updates) = read_doc_updates(conn, &req.doc_id).await?;
    let doc_exists_on_disk = doc_snap.is_some() || !doc_updates.is_empty();

    let existing_js_receipt = dp_table
        .get_raw_row(&req.doc_id)
        .and_then(|row| row.get(SHARE_IMPORT_RECEIPT_PROPERTY_ID).cloned());
    if let Some(raw_val) = existing_js_receipt {
        let Some(raw_str) = raw_val.as_str() else {
            return Err(StoreError::InvalidProtocol(
                "import-conflict: malformed share import receipt".into(),
            ));
        };
        let Some((rec_attempt, rec_state)) = parse_js_share_receipt(raw_str) else {
            return Err(StoreError::InvalidProtocol(
                "import-conflict: invalid share import receipt JSON".into(),
            ));
        };
        if rec_attempt != attempt_id {
            return Err(StoreError::InvalidProtocol(
                "import-conflict: receipt attemptId mismatch".into(),
            ));
        }
        if rec_state == JsShareReceiptState::Committed {
            if !doc_exists_on_disk {
                return Err(StoreError::InvalidProtocol(
                    "import-conflict: committed receipt without document".into(),
                ));
            }
            return Ok(ShareIngestOutcome {
                already_committed: true,
                doc_id: req.doc_id.clone(),
                inserted_text: String::new(),
                blob_keys: Vec::new(),
            });
        }
    }

    // 2. Load workspace root doc early to validate `tag_ids` & `collection_id` before mutating.
    let mut root_opt = if !workspace_id.is_empty() && workspace_id != req.doc_id {
        let (root_snap, root_updates) = read_doc_updates(conn, workspace_id).await?;
        let mut root = WorkspaceRootDoc::new(workspace_id, client_id);
        if let Some(ref bin) = root_snap {
            root.apply_remote_update(bin)?;
        }
        for bin in &root_updates {
            root.apply_remote_update(bin)?;
        }
        let has_existing_page = root
            .get_page(&req.doc_id)
            .map_err(|e| StoreError::YOcto(e.to_string()))?
            .is_some();
        if !has_existing_page && !doc_exists_on_disk {
            let defined_tags = root.defined_tag_ids()?;
            for tag_id in req
                .tag_ids
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                if !defined_tags.contains(tag_id) {
                    return Err(StoreError::InvalidProtocol(format!(
                        "destination-not-found: missing tag {tag_id:?}"
                    )));
                }
            }
            if let Some(col_id) = req
                .collection_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && root.collection_allow_list(col_id)?.is_none()
            {
                return Err(StoreError::InvalidProtocol(format!(
                    "destination-not-found: missing collection {col_id:?}"
                )));
            }
        }
        Some(root)
    } else {
        None
    };

    // 3. Persist SHA-256 content-addressed blobs (`blobs`).
    let mut blob_keys = Vec::with_capacity(attachment_slices.len());
    for &(spec, data, ref content_key) in attachment_slices {
        sqlx::query(
            "INSERT INTO blobs (key, data, mime, size) VALUES ($1, $2, $3, $4) \
             ON CONFLICT(key) DO UPDATE SET data = $2, mime = $3, size = $4, deleted_at = NULL;",
        )
        .bind(content_key)
        .bind(data)
        .bind(&spec.mime_type)
        .bind(data.len() as i64)
        .execute(&mut *conn)
        .await?;
        blob_keys.push(content_key.clone());
    }

    // 4. Reconstruct `PageDocSession`, validate `hasValidSharePlan`, and author missing blocks.
    let mut session = PageDocSession::new(&req.doc_id, client_id)
        .map_err(|e| StoreError::YOcto(e.to_string()))?;
    if let Some(ref bin) = doc_snap {
        session
            .apply_remote_update_v1(bin)
            .map_err(|e| StoreError::InvalidBinary(e.to_string()))?;
    }
    for bin in &doc_updates {
        session
            .apply_remote_update_v1(bin)
            .map_err(|e| StoreError::InvalidBinary(e.to_string()))?;
    }
    let sv_before = if doc_exists_on_disk {
        session
            .encode_state_vector_v1()
            .map_err(|e| StoreError::YOcto(e.to_string()))?
    } else {
        Vec::new()
    };

    let page_block_id = format!("{prefix}-page");
    let surface_block_id = format!("{prefix}-surface");
    let note_block_id = format!("{prefix}-note");

    let (existing_blocks, current_page_title) = if doc_exists_on_disk {
        let snap = session
            .read_page_snapshot()
            .map_err(|e| StoreError::YOcto(e.to_string()))?;
        let map = collect_existing_blocks(&snap);
        for (bid, (flav, _)) in &map {
            if flav == "affine:page" && bid != &page_block_id {
                return Err(StoreError::InvalidProtocol(
                    "import-conflict: foreign affine:page block in target document".into(),
                ));
            }
            if flav == "affine:surface" && bid != &surface_block_id {
                return Err(StoreError::InvalidProtocol(
                    "import-conflict: foreign affine:surface block in target document".into(),
                ));
            }
        }
        (map, snap.title().to_string())
    } else {
        (BTreeMap::new(), String::new())
    };

    let root_existing_title = root_opt
        .as_ref()
        .and_then(|r| r.get_page(&req.doc_id).ok().flatten())
        .map(|p| p.title)
        .unwrap_or_default();
    let (next_root_title, next_page_title) =
        reconcile_share_titles(&root_existing_title, &current_page_title, &req.title);

    let mut ts = req.now_ms.max(0) as u64;
    let mut did_mutate_doc = false;
    if !check_plan_block(&existing_blocks, &page_block_id, "affine:page", None)? {
        session
            .add_block(
                &page_block_id,
                BlockSpec::Page {
                    title: next_page_title.clone(),
                },
                None,
                None,
                ts,
            )
            .map_err(|e| StoreError::YOcto(e.to_string()))?;
        did_mutate_doc = true;
    } else if next_page_title != current_page_title {
        let old_utf16 = current_page_title.encode_utf16().count() as u64;
        if old_utf16 > 0 {
            session
                .remove_text(&page_block_id, "prop:title", 0, old_utf16, ts)
                .map_err(|e| StoreError::YOcto(e.to_string()))?;
        }
        if !next_page_title.is_empty() {
            session
                .insert_text(&page_block_id, "prop:title", 0, &next_page_title, ts)
                .map_err(|e| StoreError::YOcto(e.to_string()))?;
        }
        did_mutate_doc = true;
    }
    ts = ts.saturating_add(1);

    if !check_plan_block(
        &existing_blocks,
        &surface_block_id,
        "affine:surface",
        Some(&page_block_id),
    )? {
        session
            .add_block(
                &surface_block_id,
                BlockSpec::Surface,
                Some(&page_block_id),
                None,
                ts,
            )
            .map_err(|e| StoreError::YOcto(e.to_string()))?;
        did_mutate_doc = true;
    }
    ts = ts.saturating_add(1);

    if !check_plan_block(
        &existing_blocks,
        &note_block_id,
        "affine:note",
        Some(&page_block_id),
    )? {
        session
            .add_block(
                &note_block_id,
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
                Some(&page_block_id),
                None,
                ts,
            )
            .map_err(|e| StoreError::YOcto(e.to_string()))?;
        did_mutate_doc = true;
    }
    ts = ts.saturating_add(1);

    let (inserted_text, leaf_mutated) = author_share_blocks_idempotent(
        &mut session,
        &existing_blocks,
        &note_block_id,
        &prefix,
        req,
        attachment_slices,
        ts,
    )?;
    did_mutate_doc |= leaf_mutated;

    let base_ts = millis_to_naive_utc(req.now_ms);
    if did_mutate_doc {
        let doc_delta = if doc_exists_on_disk {
            session
                .encode_diff_v1(&sv_before)
                .map_err(|e| StoreError::YOcto(e.to_string()))?
        } else {
            session
                .encode_update_v1()
                .map_err(|e| StoreError::YOcto(e.to_string()))?
        };
        append_doc_update_and_clock(conn, &req.doc_id, &doc_delta, base_ts).await?;
    }

    // 5. Register page, reconcile root title, and apply `tag_ids` + `collection_id` via
    //    incremental transaction commits (zero historical delete-set re-encoding).
    if let Some(ref mut root) = root_opt {
        if !root.is_meta_initialized()
            && let Some(init_delta) = root.initialize_meta()?
        {
            append_doc_update_and_clock(conn, workspace_id, &init_delta, base_ts).await?;
        }
        let created = root.create_page(
            PageIdSource::Explicit(&req.doc_id),
            &next_root_title,
            req.now_ms,
        )?;
        if let Some(create_delta) = created.update {
            append_doc_update_and_clock(conn, workspace_id, &create_delta, base_ts).await?;
        } else if next_root_title != root_existing_title
            && let Some(rename_delta) = root.rename_page(&req.doc_id, &next_root_title)?
        {
            append_doc_update_and_clock(conn, workspace_id, &rename_delta, base_ts).await?;
        }
        if let Some(dest_delta) = root.apply_share_destinations(
            &req.doc_id,
            &req.tag_ids,
            req.collection_id.as_deref(),
            false,
        )? {
            append_doc_update_and_clock(conn, workspace_id, &dest_delta, base_ts).await?;
        }
    }

    write_share_witness(conn, &mut dp_table, &req.doc_id, attempt_id, req.now_ms).await?;

    Ok(ShareIngestOutcome {
        already_committed: false,
        doc_id: req.doc_id.clone(),
        inserted_text,
        blob_keys,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        share_ingest::{SharePayloadKind, is_share_durably_committed, serialize_js_share_receipt},
        sqlite::SqliteDocStorage,
        workspace_db::WorkspaceDbTableName,
    };

    const V2_ALLOWED_TABLES: &[&str] = &[
        "meta",
        "snapshots",
        "updates",
        "clocks",
        "blobs",
        "peer_clocks",
        "peer_blob_sync",
        "idx_snapshots",
        "indexer_sync",
        "_sqlx_migrations",
    ];

    #[tokio::test]
    async fn share_ingest_keeps_sqlite_tables_strictly_within_v2_import_whitelist_and_is_idempotent()
     {
        let dir =
            std::env::temp_dir().join(format!("affine-share-whitelist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("ws-share.db");

        let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
        storage.connect().await.unwrap();
        storage.set_space_id("ws-share").await.unwrap();
        storage.close().await;

        let req = ShareIngestRequest {
            share_id: "share-event-1".into(),
            import_attempt_id: "attempt-1".into(),
            doc_id: "shared-doc-1".into(),
            kind: SharePayloadKind::Text,
            title: "Shared note".into(),
            text_or_url: "Captured from share sheet".into(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 42,
            now_ms: 10_000,
        };

        let first = ingest_share_item_into_sqlite(&db_path, "ws-share", &req, &[])
            .await
            .unwrap();
        assert!(!first.already_committed);
        assert_eq!(first.doc_id, "shared-doc-1");
        assert!(
            is_share_durably_committed(&db_path, "share-event-1")
                .await
                .unwrap()
        );

        let second = ingest_share_item_into_sqlite(&db_path, "ws-share", &req, &[])
            .await
            .unwrap();
        assert!(second.already_committed);
        assert_eq!(second.doc_id, "shared-doc-1");

        // Verify SQLite contains zero non-whitelisted tables (strict V2_IMPORT_SCHEMA_RULES check).
        let opts = SqliteConnectOptions::new()
            .filename(&db_path)
            .read_only(true);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        let rows = sqlx::query(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name;",
        )
        .fetch_all(&mut conn)
        .await
        .unwrap();
        let table_names: Vec<String> = rows
            .iter()
            .map(|r| r.try_get::<String, _>("name").unwrap())
            .collect();
        let _ = conn.close().await;

        assert!(
            !table_names.iter().any(|t| t == "share_ingest_receipts"),
            "share_ingest_receipts must not exist inside workspace SQLite DB: {table_names:?}"
        );
        for table in &table_names {
            assert!(
                V2_ALLOWED_TABLES.contains(&table.as_str()),
                "unexpected non-whitelisted SQLite table `{table}` in {table_names:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn concurrent_share_ingests_preserve_both_sidecar_receipts() {
        let dir =
            std::env::temp_dir().join(format!("affine-share-concurrent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("ws-share-concurrent.db");

        let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
        storage.connect().await.unwrap();
        storage.set_space_id("ws-share-concurrent").await.unwrap();
        storage.close().await;

        let req_a = ShareIngestRequest {
            share_id: "share-concurrent-a".into(),
            import_attempt_id: "attempt-a".into(),
            doc_id: "shared-doc-a".into(),
            kind: SharePayloadKind::Text,
            title: "Concurrent A".into(),
            text_or_url: "Body A".into(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 101,
            now_ms: 20_000,
        };
        let req_b = ShareIngestRequest {
            share_id: "share-concurrent-b".into(),
            import_attempt_id: "attempt-b".into(),
            doc_id: "shared-doc-b".into(),
            kind: SharePayloadKind::Text,
            title: "Concurrent B".into(),
            text_or_url: "Body B".into(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 102,
            now_ms: 20_010,
        };

        let (res_a, res_b) = tokio::join!(
            ingest_share_item_into_sqlite(&db_path, "ws-share-concurrent", &req_a, &[]),
            ingest_share_item_into_sqlite(&db_path, "ws-share-concurrent", &req_b, &[]),
        );
        let out_a = res_a.expect("first concurrent share ingest must succeed");
        let out_b = res_b.expect("second concurrent share ingest must succeed");
        assert!(!out_a.already_committed);
        assert!(!out_b.already_committed);
        assert!(
            is_share_durably_committed(&db_path, "share-concurrent-a")
                .await
                .unwrap()
        );
        assert!(
            is_share_durably_committed(&db_path, "share-concurrent-b")
                .await
                .unwrap()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stale_receipt_without_committed_import_is_not_committed_and_retry_imports_once() {
        // A crash after the sidecar write and before `COMMIT` leaves a receipt whose import never
        // committed, for a new document and for a document that already holds rows and a
        // `preparing` receipt of an interrupted import of the same attempt. A receipt file written
        // before receipts named their attempt must not accept those rows either.
        for (existing_rows, receipt_without_attempt, preparing) in [
            (false, false, false),
            (true, false, true),
            (true, true, true),
            (true, true, false),
        ] {
            let case = format!(
                "existing_rows = {existing_rows}, receipt_without_attempt = \
                 {receipt_without_attempt}"
            );
            let dir = std::env::temp_dir().join(format!(
                "affine-share-stale-receipt-{existing_rows}-{receipt_without_attempt}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let db_path = dir.join("ws-share-stale.db");

            let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
            storage.connect().await.unwrap();
            storage.set_space_id("ws-share-stale").await.unwrap();
            if existing_rows {
                let mut page = PageDocSession::new("doc-k", 41).unwrap();
                page.add_block(
                    "share-attempt-stale-page",
                    BlockSpec::Page {
                        title: "Stale receipt".into(),
                    },
                    None,
                    None,
                    1,
                )
                .unwrap();
                storage
                    .push_update("doc-k", page.encode_update_v1().unwrap(), 10_000)
                    .await
                    .unwrap();
            }
            if preparing {
                let mut db = crate::workspace_db::WorkspaceDb::new("ws-share-stale", "local", 42);
                let mut row = serde_json::Map::new();
                row.insert("id".into(), "doc-k".into());
                row.insert(
                    SHARE_IMPORT_RECEIPT_PROPERTY_ID.into(),
                    serialize_js_share_receipt("attempt-stale", JsShareReceiptState::Preparing)
                        .into(),
                );
                let dp_bin = db
                    .upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
                    .unwrap();
                storage
                    .push_update(
                        &WorkspaceDbTableName::DocProperties.local_doc_id(),
                        dp_bin,
                        10_001,
                    )
                    .await
                    .unwrap();
            }
            storage.close().await;

            let sidecar = receipts_sidecar_path(&db_path);
            if receipt_without_attempt {
                std::fs::write(
                    &sidecar,
                    br#"{"share-stale":{"docId":"doc-k","committedAt":1}}"#,
                )
                .unwrap();
            } else {
                let stale = BTreeMap::from([(
                    "share-stale".to_string(),
                    ShareReceiptEntry {
                        doc_id: "doc-k".into(),
                        committed_at: 1,
                        attempt_id: "attempt-stale".into(),
                        legacy_migrated: false,
                    },
                )]);
                save_share_receipts_atomic(&sidecar, &stale).unwrap();
            }
            assert!(
                !is_share_durably_committed(&db_path, "share-stale")
                    .await
                    .unwrap(),
                "{case}"
            );

            let req = ShareIngestRequest {
                share_id: "share-stale".into(),
                import_attempt_id: "attempt-stale".into(),
                doc_id: "doc-k".into(),
                kind: SharePayloadKind::Pdf,
                title: "Stale receipt".into(),
                text_or_url: String::new(),
                secondary_text: "Body after crash".into(),
                tag_ids: Vec::new(),
                collection_id: None,
                attachments: vec![ShareIngestAttachmentSpec {
                    blob_key: String::new(),
                    file_name: "note.pdf".into(),
                    mime_type: "application/pdf".into(),
                    byte_offset: 0,
                    byte_len: 4,
                }],
                client_id: 103,
                now_ms: 30_000,
            };
            let out = ingest_share_item_into_sqlite(&db_path, "ws-share-stale", &req, b"test")
                .await
                .unwrap();
            assert!(!out.already_committed, "{case}");
            assert_eq!(out.blob_keys.len(), 1);
            assert!(
                is_share_durably_committed(&db_path, "share-stale")
                    .await
                    .unwrap(),
                "{case}"
            );
            let again = ingest_share_item_into_sqlite(&db_path, "ws-share-stale", &req, b"test")
                .await
                .unwrap();
            assert!(again.already_committed, "{case}");
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
            storage.connect().await.unwrap();
            let bin = storage.get_doc("doc-k").await.unwrap().unwrap().bin;
            storage.close().await;
            let mut verify = PageDocSession::new("doc-k", 43).unwrap();
            verify.apply_remote_update_v1(&bin).unwrap();
            let snapshot = verify.read_page_snapshot().unwrap();
            assert_eq!(snapshot.root.as_ref().unwrap().walk().count(), 5, "{case}");
            assert!(
                format!("{:?}", verify.read_page_snapshot().unwrap()).contains("Body after crash"),
                "{case}"
            );

            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    fn text_share_request(
        share_id: &str,
        attempt: &str,
        doc_id: &str,
        now_ms: i64,
    ) -> ShareIngestRequest {
        ShareIngestRequest {
            share_id: share_id.into(),
            import_attempt_id: attempt.into(),
            doc_id: doc_id.into(),
            kind: SharePayloadKind::Text,
            title: "Shared note".into(),
            text_or_url: "Body text".into(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 77,
            now_ms,
        }
    }

    #[tokio::test]
    async fn share_ingest_tombstone_matrix_before_delete_after_delete_and_idempotent_replay() {
        let dir = std::env::temp_dir().join(format!(
            "affine-share-tombstone-matrix-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("ws-tomb.db");

        let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
        storage.connect().await.unwrap();
        storage.set_space_id("ws-tomb").await.unwrap();
        storage.close().await;

        // 1. Write before delete commits cleanly, then permanent delete removes rows + writes tombstones.
        let req_before = text_share_request("share-before", "attempt-before", "doc-before", 10_000);
        let out_before = ingest_share_item_into_sqlite(&db_path, "ws-tomb", &req_before, &[])
            .await
            .unwrap();
        assert!(!out_before.already_committed);
        assert!(
            is_share_durably_committed(&db_path, "share-before")
                .await
                .unwrap()
        );

        let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
        storage.connect().await.unwrap();
        storage
            .apply_session_mutations_atomic(
                &["doc-before".to_string()],
                &["doc-before".to_string()],
                &[],
                &[],
                &[],
                None,
                None,
                11_000,
            )
            .await
            .unwrap();
        assert!(
            storage
                .get_doc_readonly("doc-before")
                .await
                .unwrap()
                .is_none()
        );

        // 2. Replaying the same share_id + attempt after delete returns already_committed without
        //    resurrecting doc rows.
        let replay = ingest_share_item_into_sqlite(&db_path, "ws-tomb", &req_before, &[])
            .await
            .unwrap();
        assert!(replay.already_committed);
        assert_eq!(replay.doc_id, "doc-before");
        assert!(
            storage
                .get_doc_readonly("doc-before")
                .await
                .unwrap()
                .is_none()
        );

        // 3. Delete committed first (covering both __deleted_doc__ and __pending_remote_delete__
        //    markers individually): a new share targeting the tombstoned doc_id must fail before
        //    writing blobs, doc updates, root metadata, docProperties, or sidecar receipts.
        let cases = [
            ("doc-del-local", vec!["doc-del-local".to_string()], vec![]),
            (
                "doc-del-pending",
                vec![],
                vec!["doc-del-pending".to_string()],
            ),
        ];
        for (doc_id, local_del, remote_del) in cases {
            storage
                .apply_session_mutations_atomic(
                    &local_del,
                    &remote_del,
                    &[],
                    &[],
                    &[],
                    None,
                    None,
                    12_000,
                )
                .await
                .unwrap();

            let mut req_after = ShareIngestRequest {
                share_id: format!("share-after-{doc_id}"),
                import_attempt_id: format!("attempt-after-{doc_id}"),
                doc_id: doc_id.into(),
                kind: SharePayloadKind::Pdf,
                title: "Blocked share".into(),
                text_or_url: String::new(),
                secondary_text: "Must not land".into(),
                tag_ids: Vec::new(),
                collection_id: None,
                attachments: vec![ShareIngestAttachmentSpec {
                    blob_key: String::new(),
                    file_name: "blocked.pdf".into(),
                    mime_type: "application/pdf".into(),
                    byte_offset: 0,
                    byte_len: 8,
                }],
                client_id: 78,
                now_ms: 13_000,
            };
            let payload = b"%PDF-1.7";
            let err = ingest_share_item_into_sqlite(&db_path, "ws-tomb", &req_after, payload)
                .await
                .unwrap_err();
            assert!(
                matches!(err, StoreError::DocNotFound(ref id) if id == doc_id),
                "tombstoned target {doc_id} must be rejected with DocNotFound, got {err:?}"
            );
            assert!(storage.get_doc_readonly(doc_id).await.unwrap().is_none());
            assert!(storage.list_blobs().await.unwrap().is_empty());
            assert!(
                !is_share_durably_committed(&db_path, &req_after.share_id)
                    .await
                    .unwrap()
            );
            let sidecar_map = load_share_receipts(&receipts_sidecar_path(&db_path)).unwrap();
            assert!(!sidecar_map.contains_key(&req_after.share_id));

            // A new share_id targeting `doc-before` (which was deleted after share-before) must
            // also be rejected.
            req_after.share_id = format!("share-new-on-deleted-{doc_id}");
            req_after.doc_id = "doc-before".into();
            let err2 = ingest_share_item_into_sqlite(&db_path, "ws-tomb", &req_after, payload)
                .await
                .unwrap_err();
            assert!(matches!(err2, StoreError::DocNotFound(ref id) if id == "doc-before"));
        }

        storage.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sidecar_write_succeeded_then_db_commit_failed_restores_single_key_and_rolls_back_db() {
        let dir = std::env::temp_dir().join(format!(
            "affine-share-single-key-rollback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("ws-rollback.db");

        let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
        storage.connect().await.unwrap();
        storage.set_space_id("ws-rollback").await.unwrap();
        storage.close().await;

        // Seed existing committed share + a stale uncommitted entry for another share ID.
        let kept_req =
            text_share_request("share-existing", "attempt-existing", "doc-existing", 1_000);
        ingest_share_item_into_sqlite(&db_path, "ws-rollback", &kept_req, &[])
            .await
            .unwrap();
        let sidecar_path = receipts_sidecar_path(&db_path);
        let mut seeded = load_share_receipts(&sidecar_path).unwrap();
        let stale_entry = ShareReceiptEntry {
            doc_id: "doc-stale-old".into(),
            committed_at: 42,
            attempt_id: "stale-attempt".into(),
            legacy_migrated: false,
        };
        seeded.insert("share-stale-retry".into(), stale_entry.clone());
        save_share_receipts_atomic(&sidecar_path, &seeded).unwrap();

        // Case A: brand-new share_id whose sidecar write succeeds, then DB COMMIT fails ->
        // sidecar removes only `share-new-fail` while keeping `share-existing` and `share-stale-retry`.
        let new_fail_req =
            text_share_request("share-new-fail", "attempt-new-fail", "doc-new-fail", 2_000);
        let slices_a = validate_share_request(&new_fail_req, &[]).unwrap();
        let opts = SqliteConnectOptions::new()
            .filename(&db_path)
            .foreign_keys(true)
            .synchronous(SqliteSynchronous::Full)
            .journal_mode(SqliteJournalMode::Wal);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query("BEGIN IMMEDIATE;")
            .execute(&mut conn)
            .await
            .unwrap();
        let tx_res_a = run_locked_share_ingest_tx(
            &mut conn,
            &sidecar_path,
            "ws-rollback",
            &new_fail_req,
            &slices_a,
        )
        .await;
        let err_a = commit_or_rollback_locked_tx(&mut conn, &sidecar_path, tx_res_a, async |_| {
            Err(StoreError::InvalidProtocol(
                "simulated commit failure".into(),
            ))
        })
        .await
        .unwrap_err();
        assert!(err_a.to_string().contains("simulated commit failure"));
        let _ = conn.close().await;

        let after_a = load_share_receipts(&sidecar_path).unwrap();
        assert!(after_a.contains_key("share-existing"));
        assert_eq!(after_a.get("share-stale-retry"), Some(&stale_entry));
        assert!(!after_a.contains_key("share-new-fail"));

        // Case B: stale share_id overwritten in sidecar, then DB COMMIT fails ->
        // single-key rollback restores the exact prior entry.
        let retry_fail_req = text_share_request(
            "share-stale-retry",
            "attempt-retry-fail",
            "doc-retry-fail",
            3_000,
        );
        let slices_b = validate_share_request(&retry_fail_req, &[]).unwrap();
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query("BEGIN IMMEDIATE;")
            .execute(&mut conn)
            .await
            .unwrap();
        let tx_res_b = run_locked_share_ingest_tx(
            &mut conn,
            &sidecar_path,
            "ws-rollback",
            &retry_fail_req,
            &slices_b,
        )
        .await;
        let err_b = commit_or_rollback_locked_tx(&mut conn, &sidecar_path, tx_res_b, async |_| {
            Err(StoreError::InvalidProtocol(
                "simulated commit failure B".into(),
            ))
        })
        .await
        .unwrap_err();
        assert!(err_b.to_string().contains("simulated commit failure B"));
        let _ = conn.close().await;

        let after_b = load_share_receipts(&sidecar_path).unwrap();
        assert!(after_b.contains_key("share-existing"));
        assert_eq!(after_b.get("share-stale-retry"), Some(&stale_entry));

        let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
        storage.connect().await.unwrap();
        assert!(
            storage
                .get_doc_readonly("doc-new-fail")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            storage
                .get_doc_readonly("doc-retry-fail")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            storage
                .get_doc_readonly("doc-existing")
                .await
                .unwrap()
                .is_some()
        );
        storage.close().await;

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn failed_commit_after_lock_release_keeps_receipts_that_another_writer_committed() {
        // SQLite ends the transaction and releases the write lock when `COMMIT` fails with
        // `SQLITE_IOERR_WRITE`, so writer B can commit before writer A restores its sidecar keys.
        // B commits either another share or the same share and attempt as A.
        for (case, b_share, b_attempt, b_doc) in [
            ("other-share", "share-b", "attempt-b", "doc-b"),
            ("same-share", "share-a", "attempt-a", "doc-a"),
        ] {
            let dir = std::env::temp_dir().join(format!(
                "affine-share-commit-lock-release-{case}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let db_path = dir.join("ws-lock-release.db");
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
            storage.connect().await.unwrap();
            storage.set_space_id("ws-lock-release").await.unwrap();
            storage.close().await;
            let sidecar_path = receipts_sidecar_path(&db_path);

            let req_a = text_share_request("share-a", "attempt-a", "doc-a", 1_000);
            let req_b = text_share_request(b_share, b_attempt, b_doc, 2_000);
            let slices = validate_share_request(&req_a, &[]).unwrap();
            let opts = SqliteConnectOptions::new()
                .filename(&db_path)
                .journal_mode(SqliteJournalMode::Wal)
                .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS));
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("BEGIN IMMEDIATE;")
                .execute(&mut conn)
                .await
                .unwrap();
            let tx_res = run_locked_share_ingest_tx(
                &mut conn,
                &sidecar_path,
                "ws-lock-release",
                &req_a,
                &slices,
            )
            .await;
            let err = commit_or_rollback_locked_tx(&mut conn, &sidecar_path, tx_res, async |c| {
                sqlx::query("ROLLBACK;").execute(&mut *c).await?;
                let out_b =
                    ingest_share_item_into_sqlite(&db_path, "ws-lock-release", &req_b, &[]).await?;
                assert!(!out_b.already_committed, "{case}");
                Err(StoreError::InvalidProtocol(
                    "simulated SQLITE_IOERR_WRITE".into(),
                ))
            })
            .await
            .unwrap_err();
            assert!(err.to_string().contains("SQLITE_IOERR_WRITE"), "{case}");
            let _ = conn.close().await;

            let sidecar = load_share_receipts(&sidecar_path).unwrap();
            let b_entry = sidecar
                .get(b_share)
                .expect("committed receipt of B must remain");
            assert_eq!(b_entry.attempt_id, b_attempt, "{case}");
            assert_eq!(b_entry.doc_id, b_doc, "{case}");
            assert!(
                is_share_durably_committed(&db_path, b_share).await.unwrap(),
                "{case}"
            );
            if b_share != "share-a" {
                assert!(!sidecar.contains_key("share-a"), "{case}");
                assert!(
                    !is_share_durably_committed(&db_path, "share-a")
                        .await
                        .unwrap(),
                    "{case}"
                );
            }

            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn legacy_receipt_of_deleted_doc_migrates_without_recreating_doc_properties() {
        let dir =
            std::env::temp_dir().join(format!("affine-share-legacy-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("ws-legacy-gone.db");
        let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
        storage.connect().await.unwrap();
        storage.set_space_id("ws-legacy-gone").await.unwrap();
        let opts = SqliteConnectOptions::new().filename(&db_path);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query(
            "CREATE TABLE share_ingest_receipts (share_id TEXT PRIMARY KEY, doc_id TEXT NOT NULL, \
             committed_at INTEGER NOT NULL);",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query("INSERT INTO share_ingest_receipts VALUES ('original', 'gone', 1000);")
            .execute(&mut conn)
            .await
            .unwrap();
        let gone = ["gone".to_string()];
        storage
            .apply_session_mutations_atomic(&gone, &gone, &[], &[], &[], None, None, 2_000)
            .await
            .unwrap();
        let gone_row = async |conn: &mut SqliteConnection| {
            load_share_properties(conn, 93)
                .await
                .unwrap()
                .get_raw_row("gone")
                .is_some()
        };
        assert!(!gone_row(&mut conn).await);

        // Importing another share migrates the legacy table.
        let healthy = text_share_request("next", "next-attempt", "healthy", 3_000);
        let out = ingest_share_item_into_sqlite(&db_path, "ws-legacy-gone", &healthy, &[])
            .await
            .unwrap();
        assert!(!out.already_committed);
        assert!(!gone_row(&mut conn).await);
        assert!(is_doc_permanently_deleted(&mut conn, "gone").await.unwrap());
        assert!(storage.get_doc_readonly("gone").await.unwrap().is_none());
        let sidecar = load_share_receipts(&receipts_sidecar_path(&db_path)).unwrap();
        assert!(sidecar["original"].legacy_migrated);
        assert!(!sidecar["next"].legacy_migrated);
        for share_id in ["original", "next"] {
            assert!(
                is_share_durably_committed(&db_path, share_id)
                    .await
                    .unwrap(),
                "{share_id}"
            );
        }

        // Replaying the migrated share is idempotent, and a new share for the deleted document
        // is refused.
        let replay = text_share_request("original", "", "gone", 4_000);
        let again = ingest_share_item_into_sqlite(&db_path, "ws-legacy-gone", &replay, &[])
            .await
            .unwrap();
        assert!(again.already_committed);
        assert_eq!(again.doc_id, "gone");
        let blocked = text_share_request("new-on-gone", "new-attempt", "gone", 5_000);
        let err = ingest_share_item_into_sqlite(&db_path, "ws-legacy-gone", &blocked, &[])
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::DocNotFound(ref id) if id == "gone"));
        assert!(!gone_row(&mut conn).await);

        let _ = conn.close().await;
        storage.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn append_doc_update_and_read_doc_updates_honor_rfc3339_and_utc_order() {
        let dir = std::env::temp_dir().join(format!("affine-share-ts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("ws.db");
        let storage = SqliteDocStorage::new(db_path.to_str().unwrap());
        storage.connect().await.unwrap();
        let mut conn = SqliteConnection::connect(db_path.to_str().unwrap())
            .await
            .unwrap();

        sqlx::query(
            "INSERT INTO clocks (doc_id, timestamp) VALUES ('doc-1', '2026-12-10T01:00:00.000Z')",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        let incoming = chrono::NaiveDate::from_ymd_opt(2026, 12, 10)
            .unwrap()
            .and_hms_milli_opt(2, 0, 0, 500)
            .unwrap();
        append_doc_update_and_clock(&mut conn, "doc-1", &[1, 2, 3], incoming)
            .await
            .unwrap();
        let clock = storage.get_doc_clock("doc-1").await.unwrap().unwrap();
        assert_eq!(clock.timestamp, incoming);

        sqlx::query(
            "INSERT INTO updates (doc_id, created_at, data) VALUES \
             ('doc-order', '2026-12-10 02:00:00', $1), \
             ('doc-order', '2026-12-10T03:00:00+02:00', $2), \
             ('doc-order', '2026-12-10T01:30:00.000Z', $3)",
        )
        .bind(&[3u8, 3][..])
        .bind(&[1u8, 1][..])
        .bind(&[2u8, 2][..])
        .execute(&mut conn)
        .await
        .unwrap();
        let (_, updates) = read_doc_updates(&mut conn, "doc-order").await.unwrap();
        assert_eq!(updates, vec![vec![1, 1], vec![2, 2], vec![3, 3]]);

        let _ = conn.close().await;
        storage.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
