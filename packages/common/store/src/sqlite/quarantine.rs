//! Encrypted isolation quarantine for unpushed offline updates when the server revokes access
//! (`PermissionRevoked`).
//!
//! Unpushed updates and unpushed snapshots for the revoked `(CanonicalOrigin, UserId)` are
//! authenticated-encrypted with a caller-supplied cipher (or [`Sha256HmacCipher`] keyed by a
//! 32-byte account-bound key) and stored inside the frozen `0.27.5` `peer_clocks` table under
//! `peer = quarantine:v1:<scoped_peer>` and `inventory_kind = 'revoked_quarantine'`. Plaintext
//! unpushed rows are atomically removed from active tables in the same `BEGIN IMMEDIATE`
//! transaction so a newly signed-in account on the same device can neither read nor push them.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use chrono::{DateTime, NaiveDateTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;

use super::{
    SqliteDocStorage,
    doc::{LOCAL_DELETED_DOC_PEER, PENDING_REMOTE_DELETE_PEER, is_empty_update},
    naive_utc_to_millis,
    pushed_clock::read_pushed_clock,
    receipts::RECEIPT_WATERMARK_KIND,
    scope::{quarantine_peer_key, receipt_ledger_peer_key, scoped_peer_key},
};
use crate::{
    AccountScope,
    error::{StoreError, StoreResult},
    workspace_db::PendingDocUpdate,
};

pub(super) const REVOKED_QUARANTINE_KIND: &str = "revoked_quarantine";
const ENVELOPE_VERSION: u8 = 1;
const MAC_TAG_LEN: usize = 32;

/// Authenticated encryption cipher for sealing and opening quarantined offline updates.
pub trait QuarantineCipher {
    /// Seal `plaintext` with associated data `aad` and a 24-byte `nonce`.
    fn seal(&self, aad: &[u8], nonce: &[u8; 24], plaintext: &[u8]) -> StoreResult<Vec<u8>>;

    /// Verify and decrypt `ciphertext` with associated data `aad` and `nonce`.
    fn open(&self, aad: &[u8], nonce: &[u8; 24], ciphertext: &[u8]) -> StoreResult<Vec<u8>>;
}

/// Built-in Encrypt-then-MAC cipher built purely on SHA-256 (CTR keystream + RFC 2104
/// HMAC-SHA256 tag) with domain separation and constant-time tag verification.
#[derive(Clone)]
pub struct Sha256HmacCipher {
    key: [u8; 32],
}

impl Sha256HmacCipher {
    pub const fn new(key: [u8; 32]) -> Self {
        Self { key }
    }

    fn derive_subkey(&self, label: &[u8], nonce: &[u8; 24], aad: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(label);
        hasher.update(self.key);
        hasher.update(nonce);
        hasher.update((aad.len() as u64).to_be_bytes());
        hasher.update(aad);
        hasher.finalize().into()
    }

    fn apply_ctr_stream(enc_key: &[u8; 32], input: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len());
        for (counter, chunk) in input.chunks(32).enumerate() {
            let mut block = Sha256::new();
            block.update(enc_key);
            block.update((counter as u64).to_be_bytes());
            let keystream: [u8; 32] = block.finalize().into();
            for (b, k) in chunk.iter().zip(keystream.iter()) {
                out.push(b ^ k);
            }
        }
        out
    }

    fn compute_hmac_sha256(mac_key: &[u8; 32], message: &[u8]) -> [u8; 32] {
        let mut ipad = [0x36u8; 64];
        let mut opad = [0x5cu8; 64];
        for i in 0..32 {
            ipad[i] ^= mac_key[i];
            opad[i] ^= mac_key[i];
        }
        let mut inner = Sha256::new();
        inner.update(ipad);
        inner.update(message);
        let inner_hash: [u8; 32] = inner.finalize().into();

        let mut outer = Sha256::new();
        outer.update(opad);
        outer.update(inner_hash);
        outer.finalize().into()
    }

    fn auth_tag(mac_key: &[u8; 32], nonce: &[u8; 24], aad: &[u8], ciphertext: &[u8]) -> [u8; 32] {
        let mut msg = Vec::with_capacity(24 + nonce.len() + 8 + aad.len() + 8 + ciphertext.len());
        msg.extend_from_slice(b"affine-quarantine-tag-v1");
        msg.extend_from_slice(nonce);
        msg.extend_from_slice(&(aad.len() as u64).to_be_bytes());
        msg.extend_from_slice(aad);
        msg.extend_from_slice(&(ciphertext.len() as u64).to_be_bytes());
        msg.extend_from_slice(ciphertext);
        Self::compute_hmac_sha256(mac_key, &msg)
    }
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

impl QuarantineCipher for Sha256HmacCipher {
    fn seal(&self, aad: &[u8], nonce: &[u8; 24], plaintext: &[u8]) -> StoreResult<Vec<u8>> {
        let enc_key = self.derive_subkey(b"affine-quarantine-enc-v1", nonce, aad);
        let mac_key = self.derive_subkey(b"affine-quarantine-mac-v1", nonce, aad);
        let mut out = Self::apply_ctr_stream(&enc_key, plaintext);
        let tag = Self::auth_tag(&mac_key, nonce, aad, &out);
        out.extend_from_slice(&tag);
        Ok(out)
    }

    fn open(&self, aad: &[u8], nonce: &[u8; 24], ciphertext: &[u8]) -> StoreResult<Vec<u8>> {
        if ciphertext.len() < MAC_TAG_LEN {
            return Err(StoreError::PermissionRevoked {
                code: "QUARANTINE_AUTH_FAILED".into(),
                message: "truncated quarantine ciphertext".into(),
            });
        }
        let split = ciphertext.len() - MAC_TAG_LEN;
        let (body, tag_slice) = ciphertext.split_at(split);
        let mut expected_tag = [0u8; 32];
        expected_tag.copy_from_slice(tag_slice);

        let mac_key = self.derive_subkey(b"affine-quarantine-mac-v1", nonce, aad);
        let actual_tag = Self::auth_tag(&mac_key, nonce, aad, body);
        if !ct_eq_32(&actual_tag, &expected_tag) {
            return Err(StoreError::PermissionRevoked {
                code: "QUARANTINE_AUTH_FAILED".into(),
                message: "quarantine envelope authentication failed".into(),
            });
        }
        let enc_key = self.derive_subkey(b"affine-quarantine-enc-v1", nonce, aad);
        Ok(Self::apply_ctr_stream(&enc_key, body))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct QuarantinedUpdateRow {
    timestamp_ms: i64,
    data_b64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct QuarantinedDocPayload {
    doc_id: String,
    pushed_clock_ms: Option<i64>,
    local_clock_ms: i64,
    unpushed_snapshot: Option<QuarantinedUpdateRow>,
    unpushed_updates: Vec<QuarantinedUpdateRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SealedEnvelope {
    v: u8,
    nonce_b64: String,
    ciphertext_b64: String,
}

/// Summary of an atomic revocation quarantine operation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct QuarantineSummary {
    pub quarantined_doc_ids: Vec<String>,
    pub quarantined_update_rows: usize,
}

/// Summary of an atomic quarantine restoration operation after re-authorization.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RestoreSummary {
    pub restored_doc_ids: Vec<String>,
    pub restored_update_rows: usize,
}

/// Metadata entry for a quarantined document (without decrypting its payload).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuarantinedDocEntry {
    pub doc_id: String,
    pub quarantined_at_ms: i64,
}

fn quarantine_aad(scope: &AccountScope, workspace_id: &str, doc_id: &str) -> Vec<u8> {
    let scoped = scoped_peer_key(scope);
    format!(
        "quarantine-aad:v1:{}:{}:{}:{}:{}:{}",
        scoped.len(),
        scoped,
        workspace_id.len(),
        workspace_id,
        doc_id.len(),
        doc_id
    )
    .into_bytes()
}

fn derive_doc_nonce(
    nonce_seed: &[u8; 24],
    doc_id: &str,
    now_ms: i64,
    prev_nonce: Option<&[u8; 24]>,
) -> [u8; 24] {
    let mut hasher = Sha256::new();
    hasher.update(b"affine-quarantine-nonce-v1");
    hasher.update(nonce_seed);
    hasher.update(now_ms.to_be_bytes());
    if let Some(prev) = prev_nonce {
        hasher.update(b"merge:");
        hasher.update(prev);
    }
    hasher.update((doc_id.len() as u64).to_be_bytes());
    hasher.update(doc_id.as_bytes());
    let digest: [u8; 32] = hasher.finalize().into();
    let mut nonce = [0u8; 24];
    nonce.copy_from_slice(&digest[..24]);
    nonce
}

fn open_envelope_payload(
    encoded: &str,
    aad: &[u8],
    doc_id: &str,
    cipher: &dyn QuarantineCipher,
) -> StoreResult<([u8; 24], QuarantinedDocPayload)> {
    let envelope: SealedEnvelope = serde_json::from_str(encoded)?;
    if envelope.v != ENVELOPE_VERSION {
        return Err(StoreError::InvalidProtocol(format!(
            "unsupported quarantine envelope version {}",
            envelope.v
        )));
    }
    let nonce_bytes = BASE64
        .decode(&envelope.nonce_b64)
        .map_err(|e| StoreError::InvalidBinary(e.to_string()))?;
    let nonce: [u8; 24] = nonce_bytes
        .try_into()
        .map_err(|_| StoreError::InvalidBinary("invalid quarantine nonce length".into()))?;
    let ciphertext = BASE64
        .decode(&envelope.ciphertext_b64)
        .map_err(|e| StoreError::InvalidBinary(e.to_string()))?;
    let plaintext = cipher.open(aad, &nonce, &ciphertext)?;
    let payload: QuarantinedDocPayload = serde_json::from_slice(&plaintext)?;
    if payload.doc_id != doc_id {
        return Err(StoreError::PermissionRevoked {
            code: "QUARANTINE_DOC_MISMATCH".into(),
            message: "quarantine payload doc_id mismatch".into(),
        });
    }
    Ok((nonce, payload))
}

fn merge_quarantined_payloads(
    prev: QuarantinedDocPayload,
    next: QuarantinedDocPayload,
) -> QuarantinedDocPayload {
    let pushed_clock_ms = match (prev.pushed_clock_ms, next.pushed_clock_ms) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let local_clock_ms = prev.local_clock_ms.max(next.local_clock_ms);
    let mut unpushed_updates = prev.unpushed_updates;
    let unpushed_snapshot = match (prev.unpushed_snapshot, next.unpushed_snapshot) {
        (Some(old_snap), Some(new_snap)) => {
            unpushed_updates.push(old_snap);
            Some(new_snap)
        }
        (old_snap, new_snap) => new_snap.or(old_snap),
    };
    unpushed_updates.extend(next.unpushed_updates);
    unpushed_updates.sort_by_key(|u| u.timestamp_ms);
    QuarantinedDocPayload {
        doc_id: next.doc_id,
        pushed_clock_ms,
        local_clock_ms,
        unpushed_snapshot,
        unpushed_updates,
    }
}

impl SqliteDocStorage {
    /// Atomically move all unpushed offline document updates (both persisted in SQLite and any
    /// `extra_in_memory_updates` not yet flushed) for `(scope, workspace_id)` into encrypted
    /// per-account quarantine envelopes in `peer_clocks` inside a single `BEGIN IMMEDIATE`
    /// transaction.
    ///
    /// - Never writes `extra_in_memory_updates` to active plaintext tables.
    /// - If an existing quarantine envelope already exists for `(scope, doc_id)`, authenticates
    ///   and merges it losslessly before resealing with a fresh nonce.
    /// - Preserves active rows covered by another active account's `pushed_clock`.
    pub async fn quarantine_unpushed_updates_for_revoked_scope(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
        extra_in_memory_updates: &[PendingDocUpdate],
        cipher: &dyn QuarantineCipher,
        nonce_seed: [u8; 24],
        now_ms: i64,
    ) -> StoreResult<QuarantineSummary> {
        let peer = scoped_peer_key(scope);
        let q_peer = quarantine_peer_key(scope);
        let ledger_peer = receipt_ledger_peer_key(scope);

        let mut in_mem_by_doc: BTreeMap<String, Vec<Vec<u8>>> = BTreeMap::new();
        for u in extra_in_memory_updates {
            if !is_empty_update(&u.update) {
                in_mem_by_doc
                    .entry(u.doc_id.clone())
                    .or_default()
                    .push(u.update.clone());
            }
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let clock_rows = sqlx::query("SELECT doc_id, timestamp FROM clocks ORDER BY doc_id ASC")
            .fetch_all(&mut *tx)
            .await?;

        let mut clock_map: BTreeMap<String, NaiveDateTime> = BTreeMap::new();
        let mut candidate_docs: BTreeSet<String> = in_mem_by_doc.keys().cloned().collect();
        for row in clock_rows {
            let doc_id: String = row.try_get("doc_id")?;
            let local_clock: NaiveDateTime = row.try_get("timestamp")?;
            candidate_docs.insert(doc_id.clone());
            clock_map.insert(doc_id, local_clock);
        }

        let mut summary = QuarantineSummary::default();
        for doc_id in candidate_docs {
            let is_tombstoned: bool = sqlx::query(
                "SELECT EXISTS(SELECT 1 FROM peer_clocks WHERE doc_id = $1 AND peer IN ($2, $3))",
            )
            .bind(&doc_id)
            .bind(PENDING_REMOTE_DELETE_PEER)
            .bind(LOCAL_DELETED_DOC_PEER)
            .fetch_one(&mut *tx)
            .await?
            .try_get(0)?;
            if is_tombstoned {
                continue;
            }

            let pushed_clock = read_pushed_clock(&mut tx, &peer, &doc_id).await?;
            let local_clock_opt = clock_map.get(&doc_id).copied();
            let mem_updates = in_mem_by_doc.remove(&doc_id).unwrap_or_default();
            let has_db_unpushed = local_clock_opt
                .is_some_and(|local_clock| pushed_clock.is_none_or(|pushed| local_clock > pushed));
            if !has_db_unpushed && mem_updates.is_empty() {
                continue;
            }

            let mut unpushed_snapshot = None;
            let mut unpushed_updates = Vec::new();
            let mut unpushed_timestamps = Vec::new();
            if has_db_unpushed {
                let snap_row =
                    sqlx::query("SELECT data, updated_at FROM snapshots WHERE doc_id = $1")
                        .bind(&doc_id)
                        .fetch_optional(&mut *tx)
                        .await?;
                if let Some(r) = snap_row {
                    let ts: NaiveDateTime = r.try_get("updated_at")?;
                    if pushed_clock.is_none_or(|pushed| ts > pushed) {
                        let data: Vec<u8> = r.try_get("data")?;
                        unpushed_snapshot = Some(QuarantinedUpdateRow {
                            timestamp_ms: naive_utc_to_millis(ts),
                            data_b64: BASE64.encode(data),
                        });
                    }
                }

                let update_rows = sqlx::query(
                    "SELECT created_at, data FROM updates WHERE doc_id = $1 ORDER BY created_at ASC",
                )
                .bind(&doc_id)
                .fetch_all(&mut *tx)
                .await?;
                for ur in update_rows {
                    let ts: NaiveDateTime = ur.try_get("created_at")?;
                    if pushed_clock.is_none_or(|pushed| ts > pushed) {
                        let data: Vec<u8> = ur.try_get("data")?;
                        unpushed_updates.push(QuarantinedUpdateRow {
                            timestamp_ms: naive_utc_to_millis(ts),
                            data_b64: BASE64.encode(data),
                        });
                        unpushed_timestamps.push(ts);
                    }
                }
            }

            let mut next_mem_ts = local_clock_opt
                .map(naive_utc_to_millis)
                .map_or(now_ms, |c| c.max(now_ms));
            for bin in mem_updates {
                next_mem_ts = next_mem_ts.saturating_add(1);
                unpushed_updates.push(QuarantinedUpdateRow {
                    timestamp_ms: next_mem_ts,
                    data_b64: BASE64.encode(bin),
                });
            }

            if unpushed_snapshot.is_none() && unpushed_updates.is_empty() {
                continue;
            }

            let row_count = unpushed_updates.len() + usize::from(unpushed_snapshot.is_some());
            let had_unpushed_snapshot = unpushed_snapshot.is_some();
            let new_payload = QuarantinedDocPayload {
                doc_id: doc_id.clone(),
                pushed_clock_ms: pushed_clock.map(naive_utc_to_millis),
                local_clock_ms: local_clock_opt
                    .map(naive_utc_to_millis)
                    .map_or(next_mem_ts, |c| c.max(next_mem_ts)),
                unpushed_snapshot,
                unpushed_updates,
            };

            let aad = quarantine_aad(scope, workspace_id, &doc_id);
            let existing_row = sqlx::query(
                "SELECT lifecycle FROM peer_clocks \
                 WHERE peer = $1 AND doc_id = $2 AND inventory_kind = $3",
            )
            .bind(&q_peer)
            .bind(&doc_id)
            .bind(REVOKED_QUARANTINE_KIND)
            .fetch_optional(&mut *tx)
            .await?;

            let (prev_nonce, merged_payload) = if let Some(row) = existing_row {
                let encoded: String = row.try_get("lifecycle")?;
                let (prev_nonce, prev_payload) =
                    open_envelope_payload(&encoded, &aad, &doc_id, cipher)?;
                (
                    Some(prev_nonce),
                    merge_quarantined_payloads(prev_payload, new_payload),
                )
            } else {
                (None, new_payload)
            };

            let plaintext = serde_json::to_vec(&merged_payload)?;
            let nonce = derive_doc_nonce(&nonce_seed, &doc_id, now_ms, prev_nonce.as_ref());
            let ciphertext = cipher.seal(&aad, &nonce, &plaintext)?;
            let envelope = SealedEnvelope {
                v: ENVELOPE_VERSION,
                nonce_b64: BASE64.encode(nonce),
                ciphertext_b64: BASE64.encode(ciphertext),
            };
            let envelope_json = serde_json::to_string(&envelope)?;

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
            .bind(&q_peer)
            .bind(&doc_id)
            .bind(REVOKED_QUARANTINE_KIND)
            .bind(envelope_json)
            .bind(now_ms)
            .execute(&mut *tx)
            .await?;

            // Scrub only plaintext unpushed rows not covered by any other active account's
            // pushed_clock on this shared SQLite database.
            if has_db_unpushed {
                let other_max_pushed: Option<NaiveDateTime> = sqlx::query(
                    "SELECT MAX(pushed_clock) FROM peer_clocks \
                     WHERE doc_id = $1 \
                       AND peer NOT IN ($2, $3, $4, $5, $6) \
                       AND (inventory_kind IS NULL \
                            OR inventory_kind NOT IN ('receipt_watermark', 'revoked_quarantine', 'tombstone'))",
                )
                .bind(&doc_id)
                .bind(&peer)
                .bind(&q_peer)
                .bind(&ledger_peer)
                .bind(PENDING_REMOTE_DELETE_PEER)
                .bind(LOCAL_DELETED_DOC_PEER)
                .fetch_one(&mut *tx)
                .await?
                .try_get::<Option<NaiveDateTime>, _>(0)?
                .filter(|ts| *ts != DateTime::UNIX_EPOCH.naive_utc());

                let safe_floor = match (pushed_clock, other_max_pushed) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };

                if let Some(floor) = safe_floor {
                    for ts in unpushed_timestamps {
                        if ts > floor {
                            sqlx::query(
                                "DELETE FROM updates WHERE doc_id = $1 AND created_at = $2",
                            )
                            .bind(&doc_id)
                            .bind(ts)
                            .execute(&mut *tx)
                            .await?;
                        }
                    }
                    if had_unpushed_snapshot {
                        sqlx::query("DELETE FROM snapshots WHERE doc_id = $1 AND updated_at > $2")
                            .bind(&doc_id)
                            .bind(floor)
                            .execute(&mut *tx)
                            .await?;
                    }
                    let has_baseline_rows: bool = sqlx::query(
                        "SELECT EXISTS(SELECT 1 FROM snapshots WHERE doc_id = $1) \
                             OR EXISTS(SELECT 1 FROM updates WHERE doc_id = $1)",
                    )
                    .bind(&doc_id)
                    .fetch_one(&mut *tx)
                    .await?
                    .try_get(0)?;
                    if has_baseline_rows {
                        sqlx::query("UPDATE clocks SET timestamp = $1 WHERE doc_id = $2")
                            .bind(floor)
                            .bind(&doc_id)
                            .execute(&mut *tx)
                            .await?;
                    } else {
                        sqlx::query("DELETE FROM clocks WHERE doc_id = $1")
                            .bind(&doc_id)
                            .execute(&mut *tx)
                            .await?;
                        sqlx::query("DELETE FROM indexer_sync WHERE doc_id = $1")
                            .bind(&doc_id)
                            .execute(&mut *tx)
                            .await?;
                        sqlx::query(
                            "UPDATE peer_clocks SET remote_clock = 0, pulled_remote_clock = 0 \
                             WHERE peer = $1 AND doc_id = $2",
                        )
                        .bind(&peer)
                        .bind(&doc_id)
                        .execute(&mut *tx)
                        .await?;
                    }
                } else {
                    for sql in [
                        "DELETE FROM updates WHERE doc_id = $1",
                        "DELETE FROM snapshots WHERE doc_id = $1",
                        "DELETE FROM clocks WHERE doc_id = $1",
                        "DELETE FROM indexer_sync WHERE doc_id = $1",
                    ] {
                        sqlx::query(sql).bind(&doc_id).execute(&mut *tx).await?;
                    }
                }
            }

            sqlx::query(
                "DELETE FROM peer_clocks WHERE peer = $1 AND doc_id = $2 AND inventory_kind = $3",
            )
            .bind(&ledger_peer)
            .bind(&doc_id)
            .bind(RECEIPT_WATERMARK_KIND)
            .execute(&mut *tx)
            .await?;

            summary.quarantined_doc_ids.push(doc_id);
            summary.quarantined_update_rows += row_count;
        }

        tx.commit().await?;
        Ok(summary)
    }

    /// List quarantined documents stored for `scope` without decrypting their payloads.
    pub async fn list_quarantined_docs_for_scope(
        &self,
        scope: &AccountScope,
    ) -> StoreResult<Vec<QuarantinedDocEntry>> {
        let q_peer = quarantine_peer_key(scope);
        let rows = sqlx::query(
            "SELECT doc_id, lifecycle_changed_at FROM peer_clocks \
             WHERE peer = $1 AND inventory_kind = $2 ORDER BY doc_id ASC",
        )
        .bind(&q_peer)
        .bind(REVOKED_QUARANTINE_KIND)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                let doc_id: String = r.try_get("doc_id")?;
                let ts: Option<i64> = r.try_get("lifecycle_changed_at")?;
                Ok(QuarantinedDocEntry {
                    doc_id,
                    quarantined_at_ms: ts.unwrap_or(0),
                })
            })
            .collect()
    }

    /// Atomically decrypt and restore all quarantined updates for `(scope, workspace_id)` after
    /// re-authorization. Fails without mutating any table if key or AAD authentication fails.
    pub async fn restore_quarantined_updates_for_scope(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
        cipher: &dyn QuarantineCipher,
        now_ms: i64,
    ) -> StoreResult<RestoreSummary> {
        let q_peer = quarantine_peer_key(scope);
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let rows = sqlx::query(
            "SELECT doc_id, lifecycle FROM peer_clocks \
             WHERE peer = $1 AND inventory_kind = $2 ORDER BY doc_id ASC",
        )
        .bind(&q_peer)
        .bind(REVOKED_QUARANTINE_KIND)
        .fetch_all(&mut *tx)
        .await?;

        let mut summary = RestoreSummary::default();
        for row in rows {
            let doc_id: String = row.try_get("doc_id")?;
            let encoded: String = row.try_get("lifecycle")?;
            let aad = quarantine_aad(scope, workspace_id, &doc_id);
            let (_, payload) = open_envelope_payload(&encoded, &aad, &doc_id, cipher)?;

            let mut decoded_items: Vec<(Vec<u8>, i64)> = Vec::new();
            if let Some(snap) = payload.unpushed_snapshot {
                let bytes = BASE64
                    .decode(&snap.data_b64)
                    .map_err(|e| StoreError::InvalidBinary(e.to_string()))?;
                decoded_items.push((bytes, snap.timestamp_ms.max(now_ms)));
            }
            for u in payload.unpushed_updates {
                let bytes = BASE64
                    .decode(&u.data_b64)
                    .map_err(|e| StoreError::InvalidBinary(e.to_string()))?;
                decoded_items.push((bytes, u.timestamp_ms.max(now_ms)));
            }
            let refs: Vec<(&str, &[u8], i64)> = decoded_items
                .iter()
                .map(|(bin, ts)| (doc_id.as_str(), bin.as_slice(), *ts))
                .collect();
            let committed = Self::apply_updates_on_tx(&mut tx, &refs, None).await?;
            let restored_count = committed.into_iter().flatten().count();

            sqlx::query(
                "DELETE FROM peer_clocks WHERE peer = $1 AND doc_id = $2 AND inventory_kind = $3",
            )
            .bind(&q_peer)
            .bind(&doc_id)
            .bind(REVOKED_QUARANTINE_KIND)
            .execute(&mut *tx)
            .await?;

            summary.restored_doc_ids.push(doc_id);
            summary.restored_update_rows += restored_count;
        }

        tx.commit().await?;
        Ok(summary)
    }

    /// Explicitly and permanently purge all quarantined envelopes for `scope` (for managed
    /// organization wipe policies). Returns the number of purged documents.
    pub async fn purge_quarantined_updates_for_scope(
        &self,
        scope: &AccountScope,
    ) -> StoreResult<usize> {
        let q_peer = quarantine_peer_key(scope);
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let deleted =
            sqlx::query("DELETE FROM peer_clocks WHERE peer = $1 AND inventory_kind = $2")
                .bind(&q_peer)
                .bind(REVOKED_QUARANTINE_KIND)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        tx.commit().await?;
        Ok(deleted as usize)
    }
}
