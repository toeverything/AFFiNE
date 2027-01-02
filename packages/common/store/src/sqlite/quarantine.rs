//! Encrypted isolation quarantine for unpushed offline updates when the server revokes access
//! (`PermissionRevoked`).
//!
//! Unpushed updates and unpushed snapshots for the revoked `(CanonicalOrigin, UserId)` are
//! authenticated-encrypted with a caller-supplied cipher (or [`Sha256HmacCipher`] keyed by a
//! 32-byte account-bound key) and stored inside the frozen `0.27.5` `peer_clocks` table under
//! `peer = quarantine:v1:<scoped_peer>` and `inventory_kind = 'revoked_quarantine'`. Plaintext
//! unpushed rows are atomically removed from active tables in the same `BEGIN IMMEDIATE`
//! transaction so a newly signed-in account on the same device can neither read nor push them.

use std::collections::{BTreeMap, HashMap, HashSet};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use chrono::{DateTime, NaiveDateTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{QueryBuilder, Row, Sqlite};

use super::{
    SqliteDocStorage,
    doc::{LOCAL_DELETED_DOC_PEER, PENDING_REMOTE_DELETE_PEER, is_empty_update},
    naive_utc_to_millis,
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
const SQLITE_IN_CHUNK: usize = 450;
const SQLITE_ENVELOPE_UPSERT_CHUNK: usize = 180;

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
    let s = scoped_peer_key(scope);
    let (sl, wl, dl) = (s.len(), workspace_id.len(), doc_id.len());
    format!("quarantine-aad:v1:{sl}:{s}:{wl}:{workspace_id}:{dl}:{doc_id}").into_bytes()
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

fn push_in<'a, T: sqlx::Encode<'a, Sqlite> + sqlx::Type<Sqlite> + Copy>(
    mut qb: QueryBuilder<Sqlite>,
    values: &'a [T],
) -> QueryBuilder<Sqlite> {
    qb.push(" IN (");
    let mut sep = qb.separated(", ");
    for &v in values {
        sep.push_bind(v);
    }
    qb.push(")");
    qb
}

async fn delete_in<'a, T: sqlx::Encode<'a, Sqlite> + sqlx::Type<Sqlite> + Copy>(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    sql: &'static str,
    values: &'a [T],
) -> StoreResult<()> {
    for chunk in values.chunks(SQLITE_IN_CHUNK) {
        let mut qb = push_in(QueryBuilder::new(sql), chunk);
        qb.build().execute(&mut **tx).await?;
    }
    Ok(())
}

async fn delete_peer_kind(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    peer: &str,
    kind: &str,
    ids: &[&str],
) -> StoreResult<()> {
    for chunk in ids.chunks(SQLITE_IN_CHUNK) {
        let mut qb = QueryBuilder::<Sqlite>::new("DELETE FROM peer_clocks WHERE peer = ");
        qb.push_bind(peer)
            .push(" AND inventory_kind = ")
            .push_bind(kind)
            .push(" AND doc_id");
        push_in(qb, chunk).build().execute(&mut **tx).await?;
    }
    Ok(())
}

#[derive(Default)]
struct DocQuarantineState {
    pushed: Option<NaiveDateTime>,
    local: Option<NaiveDateTime>,
    mem_updates: Vec<Vec<u8>>,
    has_db_unpushed: bool,
    had_snap: bool,
    unpushed_snap: Option<(NaiveDateTime, String)>,
    total_updates: usize,
    db_unpushed: Vec<(i64, NaiveDateTime, String)>,
    other_max: Option<NaiveDateTime>,
}

fn state_mut<'a>(
    ids: &[String],
    states: &'a mut [DocQuarantineState],
    id: &str,
) -> Option<&'a mut DocQuarantineState> {
    states.get_mut(ids.binary_search_by(|s| s.as_str().cmp(id)).ok()?)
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
        let mut candidates: BTreeMap<String, (Option<NaiveDateTime>, Vec<Vec<u8>>)> =
            BTreeMap::new();
        for u in extra_in_memory_updates
            .iter()
            .filter(|u| !is_empty_update(&u.update))
        {
            candidates
                .entry(u.doc_id.clone())
                .or_default()
                .1
                .push(u.update.clone());
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let clock_rows = sqlx::query("SELECT doc_id, timestamp FROM clocks ORDER BY doc_id ASC")
            .fetch_all(&mut *tx)
            .await?;
        for row in clock_rows {
            candidates.entry(row.try_get(0)?).or_default().0 =
                Some(super::decode_sqlite_timestamp(&row, 1)?);
        }
        if candidates.is_empty() {
            tx.commit().await?;
            return Ok(QuarantineSummary::default());
        }

        // Phase 1: Single indexed scan for tombstones, peer pushed clocks, and existing envelopes.
        let epoch = DateTime::UNIX_EPOCH.naive_utc();
        let (mut tombstoned, mut pushed_map, mut prev_envs) =
            (HashSet::new(), HashMap::new(), HashMap::new());
        let p_rows = sqlx::query(
            "SELECT peer, doc_id, pushed_clock, inventory_kind, lifecycle \
             FROM peer_clocks WHERE peer IN ($1, $2, $3, $4)",
        )
        .bind(&peer)
        .bind(&q_peer)
        .bind(PENDING_REMOTE_DELETE_PEER)
        .bind(LOCAL_DELETED_DOC_PEER)
        .fetch_all(&mut *tx)
        .await?;
        for row in p_rows {
            let (rp, id): (&str, String) = (row.try_get(0)?, row.try_get(1)?);
            if rp == peer {
                let clk = super::decode_opt_sqlite_timestamp(&row, 2)?;
                if let Some(ts) = clk.filter(|t| *t != epoch) {
                    pushed_map.insert(id, ts);
                }
            } else if rp == q_peer {
                if row.try_get::<Option<&str>, _>(3)? == Some(REVOKED_QUARANTINE_KIND) {
                    prev_envs.insert(id, row.try_get::<String, _>(4)?);
                }
            } else {
                tombstoned.insert(id);
            }
        }

        let (mut doc_ids, mut states) = (Vec::new(), Vec::new());
        for (doc_id, (local, mem_updates)) in candidates {
            if tombstoned.contains(&doc_id) {
                continue;
            }
            let pushed = pushed_map.get(&doc_id).copied();
            let has_db_unpushed = local.is_some_and(|c| pushed.is_none_or(|p| c > p));
            if !has_db_unpushed && mem_updates.is_empty() {
                continue;
            }
            doc_ids.push(doc_id);
            states.push(DocQuarantineState {
                pushed,
                local,
                mem_updates,
                has_db_unpushed,
                ..Default::default()
            });
        }

        // Phase 2a: Batch-read snapshots and updates and compare decoded NaiveDateTime in Rust.
        let db_ids: Vec<&str> = doc_ids
            .iter()
            .zip(&states)
            .filter_map(|(id, st)| st.has_db_unpushed.then_some(id.as_str()))
            .collect();
        let s_sql = "SELECT doc_id, updated_at, data FROM snapshots WHERE doc_id";
        let u_sql = "SELECT rowid, doc_id, created_at, data FROM updates WHERE doc_id";
        for chunk in db_ids.chunks(SQLITE_IN_CHUNK) {
            let mut qb = push_in(QueryBuilder::new(s_sql), chunk);
            for row in qb.build().fetch_all(&mut *tx).await? {
                if let Some(st) = state_mut(&doc_ids, &mut states, row.try_get(0)?) {
                    st.had_snap = true;
                    let ts = super::decode_sqlite_timestamp(&row, 1)?;
                    if st.pushed.is_none_or(|p| ts > p) {
                        st.unpushed_snap = Some((ts, BASE64.encode(row.try_get::<&[u8], _>(2)?)));
                    }
                }
            }
            let mut qb = push_in(QueryBuilder::new(u_sql), chunk);
            for row in qb.build().fetch_all(&mut *tx).await? {
                if let Some(st) = state_mut(&doc_ids, &mut states, row.try_get(1)?) {
                    st.total_updates += 1;
                    let ts = super::decode_sqlite_timestamp(&row, 2)?;
                    if st.pushed.is_none_or(|p| ts > p) {
                        let b64 = BASE64.encode(row.try_get::<&[u8], _>(3)?);
                        st.db_unpushed.push((row.try_get(0)?, ts, b64));
                    }
                }
            }
        }

        let has_payload = |st: &DocQuarantineState| {
            st.unpushed_snap.is_some() || !st.db_unpushed.is_empty() || !st.mem_updates.is_empty()
        };
        // Phase 2b: Batch-read other active peer pushed_clock values and fold max in Rust.
        let scrub_ids: Vec<&str> = doc_ids
            .iter()
            .zip(&states)
            .filter_map(|(id, st)| (st.has_db_unpushed && has_payload(st)).then_some(id.as_str()))
            .collect();
        let excl = [
            peer.as_str(),
            q_peer.as_str(),
            ledger_peer.as_str(),
            PENDING_REMOTE_DELETE_PEER,
            LOCAL_DELETED_DOC_PEER,
        ];
        let p_sql = "SELECT doc_id, pushed_clock FROM peer_clocks WHERE doc_id";
        for chunk in scrub_ids.chunks(SQLITE_IN_CHUNK) {
            let mut qb = push_in(QueryBuilder::new(p_sql), chunk);
            qb.push(" AND peer NOT");
            let mut qb = push_in(qb, &excl);
            qb.push(
                " AND (inventory_kind IS NULL \
                 OR inventory_kind NOT IN ('receipt_watermark', 'revoked_quarantine', 'tombstone'))",
            );
            for row in qb.build().fetch_all(&mut *tx).await? {
                let clk = super::decode_opt_sqlite_timestamp(&row, 1)?;
                if let Some(ts) = clk.filter(|t| *t != epoch)
                    && let Some(st) = state_mut(&doc_ids, &mut states, row.try_get(0)?)
                {
                    st.other_max = Some(st.other_max.map_or(ts, |p| p.max(ts)));
                }
            }
        }

        // Phase 3: Merge and seal all envelopes in memory before any write, then batch-apply.
        let (mut envs, mut del_rowids, mut del_snaps) = (Vec::new(), Vec::new(), Vec::new());
        let (mut rollbacks, mut del_clocks, mut no_base, mut wipe) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut summary = QuarantineSummary::default();

        for (doc_id, st) in doc_ids.iter().zip(&mut states) {
            if !has_payload(st) {
                continue;
            }
            let safe_floor = st.has_db_unpushed.then(|| match (st.pushed, st.other_max) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            });
            st.db_unpushed
                .sort_by_key(|&(rowid, ts, _)| (naive_utc_to_millis(ts), rowid));
            let mut updates = Vec::with_capacity(st.db_unpushed.len() + st.mem_updates.len());
            let mut deleted_updates = 0usize;
            for (rowid, ts, data_b64) in st.db_unpushed.drain(..) {
                if let Some(Some(floor)) = safe_floor
                    && ts > floor
                {
                    del_rowids.push(rowid);
                    deleted_updates += 1;
                }
                let timestamp_ms = naive_utc_to_millis(ts);
                updates.push(QuarantinedUpdateRow {
                    timestamp_ms,
                    data_b64,
                });
            }
            let local_ms = st.local.map(naive_utc_to_millis);
            let mut next_mem_ts = local_ms.map_or(now_ms, |c| c.max(now_ms));
            for bin in st.mem_updates.drain(..) {
                next_mem_ts = next_mem_ts.saturating_add(1);
                let data_b64 = BASE64.encode(bin);
                updates.push(QuarantinedUpdateRow {
                    timestamp_ms: next_mem_ts,
                    data_b64,
                });
            }
            let snap_ts = st.unpushed_snap.as_ref().map(|(ts, _)| *ts);
            let snap_row = st
                .unpushed_snap
                .take()
                .map(|(ts, data_b64)| QuarantinedUpdateRow {
                    timestamp_ms: naive_utc_to_millis(ts),
                    data_b64,
                });
            let row_count = updates.len() + usize::from(snap_row.is_some());
            let new_payload = QuarantinedDocPayload {
                doc_id: doc_id.clone(),
                pushed_clock_ms: st.pushed.map(naive_utc_to_millis),
                local_clock_ms: local_ms.map_or(next_mem_ts, |c| c.max(next_mem_ts)),
                unpushed_snapshot: snap_row,
                unpushed_updates: updates,
            };

            let aad = quarantine_aad(scope, workspace_id, doc_id);
            let (prev_nonce, merged) = if let Some(encoded) = prev_envs.remove(doc_id) {
                let (pn, prev) = open_envelope_payload(&encoded, &aad, doc_id, cipher)?;
                (Some(pn), merge_quarantined_payloads(prev, new_payload))
            } else {
                (None, new_payload)
            };
            let nonce = derive_doc_nonce(&nonce_seed, doc_id, now_ms, prev_nonce.as_ref());
            let env = SealedEnvelope {
                v: ENVELOPE_VERSION,
                nonce_b64: BASE64.encode(nonce),
                ciphertext_b64: BASE64.encode(cipher.seal(
                    &aad,
                    &nonce,
                    &serde_json::to_vec(&merged)?,
                )?),
            };
            envs.push((doc_id.as_str(), serde_json::to_string(&env)?));

            match safe_floor {
                Some(Some(floor)) => {
                    let del_snap = snap_ts.is_some_and(|ts| ts > floor);
                    if del_snap {
                        del_snaps.push(doc_id.as_str());
                    }
                    if (st.had_snap && !del_snap) || (st.total_updates > deleted_updates) {
                        rollbacks.push((doc_id.as_str(), floor));
                    } else {
                        del_clocks.push(doc_id.as_str());
                        no_base.push(doc_id.as_str());
                    }
                }
                Some(None) => {
                    wipe.push(doc_id.as_str());
                    del_snaps.push(doc_id.as_str());
                    del_clocks.push(doc_id.as_str());
                }
                None => {}
            }
            summary.quarantined_doc_ids.push(doc_id.clone());
            summary.quarantined_update_rows += row_count;
        }

        for chunk in envs.chunks(SQLITE_ENVELOPE_UPSERT_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "INSERT INTO peer_clocks \
                 (peer, doc_id, inventory_kind, lifecycle, lifecycle_changed_at, cache_token) ",
            );
            qb.push_values(chunk, |mut b, (doc_id, env_json)| {
                b.push_bind(q_peer.as_str())
                    .push_bind(*doc_id)
                    .push_bind(REVOKED_QUARANTINE_KIND)
                    .push_bind(env_json.as_str())
                    .push_bind(now_ms)
                    .push("1");
            });
            qb.push(
                " ON CONFLICT(peer, doc_id) DO UPDATE SET \
                 inventory_kind = excluded.inventory_kind, lifecycle = excluded.lifecycle, \
                 lifecycle_changed_at = excluded.lifecycle_changed_at, \
                 cache_token = MAX(peer_clocks.cache_token, 1)",
            );
            qb.build().execute(&mut *tx).await?;
        }
        delete_in(&mut tx, "DELETE FROM updates WHERE rowid", &del_rowids).await?;
        for chunk in rollbacks.chunks(SQLITE_IN_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new("INSERT INTO clocks (doc_id, timestamp) ");
            qb.push_values(chunk, |mut b, &(id, floor)| {
                b.push_bind(id).push_bind(floor);
            });
            qb.push(" ON CONFLICT(doc_id) DO UPDATE SET timestamp = excluded.timestamp");
            qb.build().execute(&mut *tx).await?;
        }
        for (sql, ids) in [
            ("DELETE FROM updates WHERE doc_id", &wipe),
            ("DELETE FROM snapshots WHERE doc_id", &del_snaps),
            ("DELETE FROM clocks WHERE doc_id", &del_clocks),
            ("DELETE FROM indexer_sync WHERE doc_id", &del_clocks),
        ] {
            delete_in(&mut tx, sql, ids).await?;
        }
        for chunk in no_base.chunks(SQLITE_IN_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "UPDATE peer_clocks SET remote_clock = 0, pulled_remote_clock = 0 WHERE peer = ",
            );
            qb.push_bind(peer.as_str()).push(" AND doc_id");
            push_in(qb, chunk).build().execute(&mut *tx).await?;
        }
        let q_ids: Vec<&str> = envs.iter().map(|(id, _)| *id).collect();
        delete_peer_kind(&mut tx, &ledger_peer, RECEIPT_WATERMARK_KIND, &q_ids).await?;
        tx.commit().await?;
        Ok(summary)
    }

    /// List quarantined documents stored for `scope` without decrypting their payloads.
    pub async fn list_quarantined_docs_for_scope(
        &self,
        scope: &AccountScope,
    ) -> StoreResult<Vec<QuarantinedDocEntry>> {
        let rows = sqlx::query(
            "SELECT doc_id, lifecycle_changed_at FROM peer_clocks \
             WHERE peer = $1 AND inventory_kind = $2 ORDER BY doc_id ASC",
        )
        .bind(quarantine_peer_key(scope))
        .bind(REVOKED_QUARANTINE_KIND)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                let ts: Option<i64> = r.try_get("lifecycle_changed_at")?;
                Ok(QuarantinedDocEntry {
                    doc_id: r.try_get("doc_id")?,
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

        let mut doc_ids: Vec<String> = Vec::with_capacity(rows.len());
        let mut items: Vec<(usize, Vec<u8>, i64)> = Vec::new();
        for row in rows {
            let doc_id: String = row.try_get(0)?;
            let aad = quarantine_aad(scope, workspace_id, &doc_id);
            let (_, payload) = open_envelope_payload(row.try_get(1)?, &aad, &doc_id, cipher)?;
            let idx = doc_ids.len();
            doc_ids.push(doc_id);
            let snap_items = payload.unpushed_snapshot.into_iter();
            for item in snap_items.chain(payload.unpushed_updates) {
                let bin = BASE64
                    .decode(&item.data_b64)
                    .map_err(|e| StoreError::InvalidBinary(e.to_string()))?;
                items.push((idx, bin, item.timestamp_ms.max(now_ms)));
            }
        }
        let all_refs: Vec<(&str, &[u8], i64)> = items
            .iter()
            .filter_map(|(i, b, ts)| doc_ids.get(*i).map(|id| (id.as_str(), b.as_slice(), *ts)))
            .collect();
        let restored_update_rows = Self::apply_updates_on_tx(&mut tx, &all_refs, None)
            .await?
            .into_iter()
            .flatten()
            .count();
        let id_refs: Vec<&str> = doc_ids.iter().map(String::as_str).collect();
        delete_peer_kind(&mut tx, &q_peer, REVOKED_QUARANTINE_KIND, &id_refs).await?;
        tx.commit().await?;
        Ok(RestoreSummary {
            restored_doc_ids: doc_ids,
            restored_update_rows,
        })
    }

    /// Explicitly and permanently purge all quarantined envelopes for `scope` (for managed
    /// organization wipe policies). Returns the number of purged documents.
    pub async fn purge_quarantined_updates_for_scope(
        &self,
        scope: &AccountScope,
    ) -> StoreResult<usize> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let deleted =
            sqlx::query("DELETE FROM peer_clocks WHERE peer = $1 AND inventory_kind = $2")
                .bind(quarantine_peer_key(scope))
                .bind(REVOKED_QUARANTINE_KIND)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        tx.commit().await?;
        Ok(deleted as usize)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use y_octo::DocOptions;

    use super::*;
    use crate::{
        CanonicalOrigin,
        sqlite::{millis_to_naive_utc, pushed_clock::read_pushed_clock},
    };

    fn test_scope(user_id: &str) -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://app.example.com").unwrap(),
            user_id: user_id.into(),
        }
    }

    fn make_update(client: u64, doc_id: &str, text: &str) -> Vec<u8> {
        let doc = DocOptions::from_identity(client, doc_id.into()).build();
        doc.get_or_create_text("content")
            .unwrap()
            .insert(0, text)
            .unwrap();
        doc.encode_update_v1().unwrap()
    }

    async fn dump_quoted_tables(storage: &SqliteDocStorage) -> Vec<(String, Vec<String>)> {
        let queries = [
            (
                "updates",
                "SELECT quote(doc_id) || '|' || quote(created_at) || '|' || quote(data) \
                 FROM updates ORDER BY doc_id ASC, created_at ASC, data ASC",
            ),
            (
                "snapshots",
                "SELECT quote(doc_id) || '|' || quote(created_at) || '|' || quote(updated_at) \
                 || '|' || quote(data) FROM snapshots ORDER BY doc_id ASC",
            ),
            (
                "clocks",
                "SELECT quote(doc_id) || '|' || quote(timestamp) FROM clocks ORDER BY doc_id ASC",
            ),
            (
                "peer_clocks",
                "SELECT quote(peer) || '|' || quote(doc_id) || '|' || quote(remote_clock) \
                 || '|' || quote(pulled_remote_clock) || '|' || quote(pushed_clock) \
                 || '|' || quote(inventory_kind) || '|' || quote(lifecycle) \
                 || '|' || quote(lifecycle_changed_at) || '|' || quote(pending_create) \
                 || '|' || quote(inventory_ready) || '|' || quote(cache_token) \
                 FROM peer_clocks ORDER BY peer ASC, doc_id ASC",
            ),
            (
                "indexer_sync",
                "SELECT quote(doc_id) || '|' || quote(indexed_clock) || '|' || quote(indexer_version) \
                 FROM indexer_sync ORDER BY doc_id ASC",
            ),
        ];
        let mut out = Vec::with_capacity(queries.len());
        for (name, sql) in queries {
            let rows: Vec<String> = sqlx::query_scalar(sql)
                .fetch_all(&storage.pool)
                .await
                .unwrap();
            out.push((name.to_string(), rows));
        }
        out
    }

    /// Reference single-document implementation matching pre-batching semantics.
    async fn reference_quarantine(
        storage: &SqliteDocStorage,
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
        let mut tx = storage.pool.begin_with("BEGIN IMMEDIATE").await?;
        let clock_rows = sqlx::query("SELECT doc_id, timestamp FROM clocks ORDER BY doc_id ASC")
            .fetch_all(&mut *tx)
            .await?;
        let mut clock_map: BTreeMap<String, NaiveDateTime> = BTreeMap::new();
        let mut candidate_docs: BTreeSet<String> = in_mem_by_doc.keys().cloned().collect();
        for row in clock_rows {
            let doc_id: String = row.try_get("doc_id")?;
            let local_clock = crate::sqlite::decode_sqlite_timestamp(&row, "timestamp")?;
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
                if let Some(r) =
                    sqlx::query("SELECT data, updated_at FROM snapshots WHERE doc_id = $1")
                        .bind(&doc_id)
                        .fetch_optional(&mut *tx)
                        .await?
                {
                    let ts = crate::sqlite::decode_sqlite_timestamp(&r, "updated_at")?;
                    if pushed_clock.is_none_or(|pushed| ts > pushed) {
                        let data: Vec<u8> = r.try_get("data")?;
                        unpushed_snapshot = Some(QuarantinedUpdateRow {
                            timestamp_ms: naive_utc_to_millis(ts),
                            data_b64: BASE64.encode(data),
                        });
                    }
                }
                let update_rows =
                    sqlx::query("SELECT rowid, created_at, data FROM updates WHERE doc_id = $1")
                        .bind(&doc_id)
                        .fetch_all(&mut *tx)
                        .await?;
                let mut keyed = Vec::with_capacity(update_rows.len());
                for ur in update_rows {
                    let rowid: i64 = ur.try_get(0)?;
                    let ts = crate::sqlite::decode_sqlite_timestamp(&ur, "created_at")?;
                    keyed.push((ts, rowid, ur.try_get::<Vec<u8>, _>("data")?));
                }
                keyed.sort_by_key(|(ts, rowid, _)| (*ts, *rowid));
                for (ts, rowid, data) in keyed {
                    if pushed_clock.is_none_or(|pushed| ts > pushed) {
                        unpushed_updates.push(QuarantinedUpdateRow {
                            timestamp_ms: naive_utc_to_millis(ts),
                            data_b64: BASE64.encode(data),
                        });
                        unpushed_timestamps.push((rowid, ts));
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
            if has_db_unpushed {
                let other_max_pushed: Option<NaiveDateTime> = sqlx::query(
                    "SELECT pushed_clock FROM peer_clocks \
                     WHERE doc_id = $1 AND peer NOT IN ($2, $3, $4, $5, $6) \
                       AND (inventory_kind IS NULL \
                            OR inventory_kind NOT IN ('receipt_watermark', 'revoked_quarantine', 'tombstone'))",
                )
                .bind(&doc_id)
                .bind(&peer)
                .bind(&q_peer)
                .bind(&ledger_peer)
                .bind(PENDING_REMOTE_DELETE_PEER)
                .bind(LOCAL_DELETED_DOC_PEER)
                .fetch_all(&mut *tx)
                .await?
                .iter()
                .map(|row| crate::sqlite::decode_sqlite_timestamp(row, 0))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|ts| *ts != DateTime::UNIX_EPOCH.naive_utc())
                .max();
                let safe_floor = match (pushed_clock, other_max_pushed) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                if let Some(floor) = safe_floor {
                    for (rowid, ts) in unpushed_timestamps {
                        if ts > floor {
                            sqlx::query("DELETE FROM updates WHERE rowid = $1")
                                .bind(rowid)
                                .execute(&mut *tx)
                                .await?;
                        }
                    }
                    if had_unpushed_snapshot {
                        let snap_ts: Option<NaiveDateTime> =
                            sqlx::query("SELECT updated_at FROM snapshots WHERE doc_id = $1")
                                .bind(&doc_id)
                                .fetch_optional(&mut *tx)
                                .await?
                                .map(|row| crate::sqlite::decode_sqlite_timestamp(&row, 0))
                                .transpose()?;
                        if snap_ts.is_some_and(|ts| ts > floor) {
                            sqlx::query("DELETE FROM snapshots WHERE doc_id = $1")
                                .bind(&doc_id)
                                .execute(&mut *tx)
                                .await?;
                        }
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

    async fn reference_restore(
        storage: &SqliteDocStorage,
        scope: &AccountScope,
        workspace_id: &str,
        cipher: &dyn QuarantineCipher,
        now_ms: i64,
    ) -> StoreResult<RestoreSummary> {
        let q_peer = quarantine_peer_key(scope);
        let mut tx = storage.pool.begin_with("BEGIN IMMEDIATE").await?;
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
            let mut decoded = Vec::new();
            for item in payload
                .unpushed_snapshot
                .into_iter()
                .chain(payload.unpushed_updates)
            {
                let bytes = BASE64
                    .decode(&item.data_b64)
                    .map_err(|e| StoreError::InvalidBinary(e.to_string()))?;
                decoded.push((bytes, item.timestamp_ms.max(now_ms)));
            }
            let refs: Vec<(&str, &[u8], i64)> = decoded
                .iter()
                .map(|(b, ts)| (doc_id.as_str(), b.as_slice(), *ts))
                .collect();
            let restored_count = SqliteDocStorage::apply_updates_on_tx(&mut tx, &refs, None)
                .await?
                .into_iter()
                .flatten()
                .count();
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

    async fn seed_branch_matrix(storage: &SqliteDocStorage) {
        let alice = test_scope("alice@example.com");
        let bob = test_scope("bob@example.com");
        let alice_peer = scoped_peer_key(&alice);
        let q_peer = quarantine_peer_key(&alice);
        let ledger_peer = receipt_ledger_peer_key(&alice);
        let cipher = Sha256HmacCipher::new([0x42u8; 32]);

        // 1. Fully synced doc (must remain untouched).
        let t_sync = storage
            .push_update(
                "doc-01-synced",
                make_update(1, "doc-01-synced", "ok"),
                1_000,
            )
            .await
            .unwrap();
        storage
            .set_scoped_pushed_clock(&alice, "doc-01-synced", t_sync)
            .await
            .unwrap();

        // 2. Tombstoned doc (must be skipped).
        storage
            .push_update("doc-02-tomb", make_update(2, "doc-02-tomb", "gone"), 1_000)
            .await
            .unwrap();
        sqlx::query("INSERT INTO peer_clocks (peer, doc_id) VALUES ($1, 'doc-02-tomb')")
            .bind(LOCAL_DELETED_DOC_PEER)
            .execute(&storage.pool)
            .await
            .unwrap();

        // 3. Pure in-memory unpushed (has_db_unpushed == false, watermark must still be deleted).
        let t_mem = storage
            .push_update(
                "doc-03-mem-only",
                make_update(3, "doc-03-mem-only", "base"),
                1_000,
            )
            .await
            .unwrap();
        storage
            .set_scoped_pushed_clock(&alice, "doc-03-mem-only", t_mem)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, inventory_kind, lifecycle) \
             VALUES ($1, 'doc-03-mem-only', $2, '{}')",
        )
        .bind(&ledger_peer)
        .bind(RECEIPT_WATERMARK_KIND)
        .execute(&storage.pool)
        .await
        .unwrap();

        // 4. safe_floor == Some(floor) && has_baseline_rows == true (via update + bob floor).
        let t4_a = storage
            .push_update(
                "doc-04-floor-upd",
                make_update(4, "doc-04-floor-upd", "u1"),
                1_000,
            )
            .await
            .unwrap();
        let t4_b = storage
            .push_update(
                "doc-04-floor-upd",
                make_update(5, "doc-04-floor-upd", "u2"),
                1_500,
            )
            .await
            .unwrap();
        storage
            .push_update(
                "doc-04-floor-upd",
                make_update(6, "doc-04-floor-upd", "u3"),
                2_000,
            )
            .await
            .unwrap();
        storage
            .set_scoped_pushed_clock(&alice, "doc-04-floor-upd", t4_a)
            .await
            .unwrap();
        storage
            .set_scoped_pushed_clock(&bob, "doc-04-floor-upd", t4_b)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO indexer_sync (doc_id, indexed_clock, indexer_version) \
             VALUES ('doc-04-floor-upd', $1, 1)",
        )
        .bind(t4_b)
        .execute(&storage.pool)
        .await
        .unwrap();

        // 5. safe_floor == Some(floor) && has_baseline_rows == true (via surviving snapshot).
        let t5_snap = millis_to_naive_utc(1_000);
        sqlx::query(
            "INSERT INTO snapshots (doc_id, data, created_at, updated_at) \
             VALUES ('doc-05-floor-snap', $1, $2, $2)",
        )
        .bind(make_update(7, "doc-05-floor-snap", "snap"))
        .bind(t5_snap)
        .execute(&storage.pool)
        .await
        .unwrap();
        storage
            .push_update(
                "doc-05-floor-snap",
                make_update(8, "doc-05-floor-snap", "u2"),
                2_000,
            )
            .await
            .unwrap();
        storage
            .set_scoped_pushed_clock(&alice, "doc-05-floor-snap", t5_snap)
            .await
            .unwrap();

        // 6. safe_floor == Some(floor) && has_baseline_rows == false (resets remote_clock = 0).
        let t6_floor = millis_to_naive_utc(1_000);
        storage
            .push_update(
                "doc-06-no-base",
                make_update(9, "doc-06-no-base", "only-unpushed"),
                2_000,
            )
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, remote_clock, pulled_remote_clock, pushed_clock) \
             VALUES ($1, 'doc-06-no-base', $2, $2, $3)",
        )
        .bind(&alice_peer)
        .bind(millis_to_naive_utc(1_800))
        .bind(t6_floor)
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO indexer_sync (doc_id, indexed_clock, indexer_version) \
             VALUES ('doc-06-no-base', $1, 1)",
        )
        .bind(t6_floor)
        .execute(&storage.pool)
        .await
        .unwrap();

        // 7. safe_floor == None (wipe 4 tables, must NOT zero peer_clocks.remote_clock).
        storage
            .push_update(
                "doc-07-wipe",
                make_update(10, "doc-07-wipe", "draft"),
                2_000,
            )
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, remote_clock, pulled_remote_clock, pushed_clock) \
             VALUES ($1, 'doc-07-wipe', $2, $2, 0)",
        )
        .bind(&alice_peer)
        .bind(millis_to_naive_utc(1_700))
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO indexer_sync (doc_id, indexed_clock, indexer_version) \
             VALUES ('doc-07-wipe', $1, 1)",
        )
        .bind(millis_to_naive_utc(1_700))
        .execute(&storage.pool)
        .await
        .unwrap();

        // 8. Existing quarantine envelope with cache_token = 5 (tests merge + MAX(cache_token, 1)).
        storage
            .push_update(
                "doc-08-merge",
                make_update(11, "doc-08-merge", "first"),
                1_000,
            )
            .await
            .unwrap();
        storage
            .quarantine_unpushed_updates_for_revoked_scope(
                &alice,
                "ws-matrix",
                &[],
                &cipher,
                [0x11u8; 24],
                1_200,
            )
            .await
            .unwrap();
        sqlx::query(
            "UPDATE peer_clocks SET cache_token = 5 WHERE peer = $1 AND doc_id = 'doc-08-merge'",
        )
        .bind(&q_peer)
        .execute(&storage.pool)
        .await
        .unwrap();
        storage
            .push_update(
                "doc-08-merge",
                make_update(12, "doc-08-merge", "second"),
                2_200,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn phase3_branch_matrix_matches_single_doc_reference_via_quote_dump() {
        let batched = SqliteDocStorage::new(":memory:");
        let reference = SqliteDocStorage::new(":memory:");
        batched.connect().await.unwrap();
        reference.connect().await.unwrap();
        seed_branch_matrix(&batched).await;
        seed_branch_matrix(&reference).await;

        let alice = test_scope("alice@example.com");
        let cipher = Sha256HmacCipher::new([0x42u8; 32]);
        let extra = vec![PendingDocUpdate {
            doc_id: "doc-03-mem-only".into(),
            update: make_update(30, "doc-03-mem-only", "-mem"),
        }];

        let b_sum = batched
            .quarantine_unpushed_updates_for_revoked_scope(
                &alice,
                "ws-matrix",
                &extra,
                &cipher,
                [0x22u8; 24],
                3_000,
            )
            .await
            .unwrap();
        let r_sum = reference_quarantine(
            &reference,
            &alice,
            "ws-matrix",
            &extra,
            &cipher,
            [0x22u8; 24],
            3_000,
        )
        .await
        .unwrap();
        assert_eq!(b_sum, r_sum);
        assert_eq!(
            dump_quoted_tables(&batched).await,
            dump_quoted_tables(&reference).await
        );

        // Tombstone one quarantined doc before restore and verify restore parity too.
        for s in [&batched, &reference] {
            sqlx::query("INSERT INTO peer_clocks (peer, doc_id) VALUES ($1, 'doc-07-wipe')")
                .bind(LOCAL_DELETED_DOC_PEER)
                .execute(&s.pool)
                .await
                .unwrap();
        }
        let b_res = batched
            .restore_quarantined_updates_for_scope(&alice, "ws-matrix", &cipher, 4_000)
            .await
            .unwrap();
        let r_res = reference_restore(&reference, &alice, "ws-matrix", &cipher, 4_000)
            .await
            .unwrap();
        assert_eq!(b_res, r_res);
        assert_eq!(
            dump_quoted_tables(&batched).await,
            dump_quoted_tables(&reference).await
        );
    }

    #[tokio::test]
    async fn mixed_timestamp_storage_classes_and_formats_respect_safe_floor() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        let alice = test_scope("alice@example.com");
        let bob = test_scope("bob@example.com");
        let carol = test_scope("carol@example.com");
        let alice_peer = scoped_peer_key(&alice);
        let bob_peer = scoped_peer_key(&bob);
        let carol_peer = scoped_peer_key(&carol);
        let cipher = Sha256HmacCipher::new([0x33u8; 32]);

        // Floor = 2023-11-14 22:13:25 (epoch 1_700_000_005s) via Bob's INTEGER pushed_clock.
        // Carol has TEXT UNIX_EPOCH that must be ignored. Alice pushed at 1_700_000_000s.
        sqlx::query(
            "INSERT INTO clocks (doc_id, timestamp) VALUES \
             ('doc-mix', '2023-11-14 22:13:30.500'), \
             ('doc-snap-del', '2023-11-14 22:13:30.000')",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, pushed_clock) VALUES \
             ($1, 'doc-mix', 1700000000), \
             ($2, 'doc-mix', 1700000005), \
             ($3, 'doc-mix', '1970-01-01 00:00:00'), \
             ($1, 'doc-snap-del', '2023-11-14 22:13:25')",
        )
        .bind(&alice_peer)
        .bind(&bob_peer)
        .bind(&carol_peer)
        .execute(&storage.pool)
        .await
        .unwrap();

        // Mix INTEGER and differing TEXT timestamp formats above and below floor 1700000005.
        let u_old_int = make_update(1, "doc-mix", "old-int");
        let u_floor_txt = make_update(2, "doc-mix", "floor-txt");
        let u_new_int = make_update(3, "doc-mix", "new-int");
        let u_new_frac = make_update(4, "doc-mix", "new-frac");
        let u_new_t = make_update(5, "doc-mix", "new-t");
        sqlx::query(
            "INSERT INTO updates (doc_id, created_at, data) VALUES ('doc-mix', 1700000002, $1)",
        )
        .bind(&u_old_int)
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO updates (doc_id, created_at, data) VALUES ('doc-mix', '2023-11-14 22:13:25.000', $1)")
            .bind(&u_floor_txt)
            .execute(&storage.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO updates (doc_id, created_at, data) VALUES ('doc-mix', 1700000008, $1)",
        )
        .bind(&u_new_int)
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO updates (doc_id, created_at, data) VALUES ('doc-mix', '2023-11-14 22:13:26.250', $1)")
            .bind(&u_new_frac)
            .execute(&storage.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO updates (doc_id, created_at, data) VALUES ('doc-mix', '2023-11-14T22:13:30.500', $1)")
            .bind(&u_new_t)
            .execute(&storage.pool)
            .await
            .unwrap();
        // Snapshot stored as INTEGER > TEXT floor must still be deleted.
        sqlx::query(
            "INSERT INTO snapshots (doc_id, data, created_at, updated_at) \
             VALUES ('doc-snap-del', $1, 1700000010, 1700000010)",
        )
        .bind(make_update(6, "doc-snap-del", "snap-int"))
        .execute(&storage.pool)
        .await
        .unwrap();

        let sum = storage
            .quarantine_unpushed_updates_for_revoked_scope(
                &alice,
                "ws-mix",
                &[],
                &cipher,
                [0x55u8; 24],
                1_700_000_050_000,
            )
            .await
            .unwrap();
        assert_eq!(sum.quarantined_doc_ids, vec!["doc-mix", "doc-snap-del"]);
        assert_eq!(sum.quarantined_update_rows, 6);

        // Only rows <= floor (1700000002 and 2023-11-14 22:13:25.000) remain for doc-mix.
        let remaining_rows: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT data FROM updates WHERE doc_id = 'doc-mix'")
                .fetch_all(&storage.pool)
                .await
                .unwrap();
        assert_eq!(remaining_rows.len(), 2);
        assert!(remaining_rows.contains(&u_old_int));
        assert!(remaining_rows.contains(&u_floor_txt));
        let clk: NaiveDateTime =
            sqlx::query_scalar("SELECT timestamp FROM clocks WHERE doc_id = 'doc-mix'")
                .fetch_one(&storage.pool)
                .await
                .unwrap();
        assert_eq!(clk, millis_to_naive_utc(1_700_000_005_000));

        // INTEGER snapshot > TEXT floor was scrubbed and doc-snap-del has no baseline rows.
        let snap_cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM snapshots WHERE doc_id = 'doc-snap-del'")
                .fetch_one(&storage.pool)
                .await
                .unwrap();
        assert_eq!(snap_cnt, 0);
        let clk_cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM clocks WHERE doc_id = 'doc-snap-del'")
                .fetch_one(&storage.pool)
                .await
                .unwrap();
        assert_eq!(clk_cnt, 0);
    }

    #[tokio::test]
    async fn chunk_boundaries_and_empty_single_doc_round_trip() {
        let alice = test_scope("alice@example.com");
        let cipher = Sha256HmacCipher::new([0x77u8; 32]);
        for count in [0usize, 1, 2, 181, 451] {
            let storage = SqliteDocStorage::new(":memory:");
            storage.connect().await.unwrap();
            let mut items: Vec<(String, Vec<u8>)> = Vec::with_capacity(count);
            for i in 0..count {
                let doc_id = format!("doc-{i:04}");
                let bin = make_update(i as u64 + 1, &doc_id, &format!("v{i}"));
                items.push((doc_id, bin));
            }
            if !items.is_empty() {
                let mut tx = storage.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
                let refs: Vec<(&str, &[u8], i64)> = items
                    .iter()
                    .map(|(id, bin)| (id.as_str(), bin.as_slice(), 1_000))
                    .collect();
                SqliteDocStorage::apply_updates_on_tx(&mut tx, &refs, None)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            }

            let q = storage
                .quarantine_unpushed_updates_for_revoked_scope(
                    &alice,
                    "ws-chunk",
                    &[],
                    &cipher,
                    [0x88u8; 24],
                    2_000,
                )
                .await
                .unwrap();
            assert_eq!(q.quarantined_doc_ids.len(), count, "count={count}");
            assert_eq!(q.quarantined_update_rows, count, "count={count}");

            let r = storage
                .restore_quarantined_updates_for_scope(&alice, "ws-chunk", &cipher, 3_000)
                .await
                .unwrap();
            assert_eq!(r.restored_doc_ids.len(), count, "count={count}");
            assert_eq!(r.restored_update_rows, count, "count={count}");
            assert!(
                storage
                    .list_quarantined_docs_for_scope(&alice)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[tokio::test]
    async fn restore_handles_tombstoned_docs_and_rolls_back_atomically_on_partial_failure() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        let alice = test_scope("alice@example.com");
        let q_peer = quarantine_peer_key(&alice);
        let cipher = Sha256HmacCipher::new([0x99u8; 32]);

        for (i, id) in ["doc-a", "doc-b", "doc-c"].iter().enumerate() {
            storage
                .push_update(id, make_update(i as u64 + 1, id, id), 1_000 + i as i64)
                .await
                .unwrap();
        }
        storage
            .quarantine_unpushed_updates_for_revoked_scope(
                &alice,
                "ws-atomic",
                &[],
                &cipher,
                [0x66u8; 24],
                2_000,
            )
            .await
            .unwrap();

        // Corrupt doc-b envelope while doc-a and doc-c remain valid -> full atomic rollback.
        let orig_b: String = sqlx::query_scalar(
            "SELECT lifecycle FROM peer_clocks WHERE peer = $1 AND doc_id = 'doc-b'",
        )
        .bind(&q_peer)
        .fetch_one(&storage.pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE peer_clocks SET lifecycle = '{\"v\":1,\"nonce_b64\":\"AA==\",\"ciphertext_b64\":\"AA==\"}' \
             WHERE peer = $1 AND doc_id = 'doc-b'",
        )
        .bind(&q_peer)
        .execute(&storage.pool)
        .await
        .unwrap();
        let before_err = dump_quoted_tables(&storage).await;
        assert!(
            storage
                .restore_quarantined_updates_for_scope(&alice, "ws-atomic", &cipher, 3_000)
                .await
                .is_err()
        );
        assert_eq!(dump_quoted_tables(&storage).await, before_err);

        // Restore valid doc-b envelope, tombstone doc-b, and verify tombstoned restore semantics.
        sqlx::query("UPDATE peer_clocks SET lifecycle = $1 WHERE peer = $2 AND doc_id = 'doc-b'")
            .bind(&orig_b)
            .bind(&q_peer)
            .execute(&storage.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO peer_clocks (peer, doc_id) VALUES ($1, 'doc-b')")
            .bind(LOCAL_DELETED_DOC_PEER)
            .execute(&storage.pool)
            .await
            .unwrap();

        let res = storage
            .restore_quarantined_updates_for_scope(&alice, "ws-atomic", &cipher, 4_000)
            .await
            .unwrap();
        assert_eq!(res.restored_doc_ids, vec!["doc-a", "doc-b", "doc-c"]);
        assert_eq!(res.restored_update_rows, 2);
        assert!(storage.get_doc("doc-a").await.unwrap().is_some());
        assert!(storage.get_doc("doc-b").await.unwrap().is_none());
        assert!(storage.get_doc("doc-c").await.unwrap().is_some());
        assert!(
            storage
                .list_quarantined_docs_for_scope(&alice)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn quarantine_unpushed_updates_honors_rfc3339_offset_pushed_clock() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        let alice = test_scope("alice");
        let peer = scoped_peer_key(&alice);
        let cipher = Sha256HmacCipher::new([0x33; 32]);
        let payload = make_update(1, "doc-off", "unpushed-after-offset");
        let local_ts = chrono::NaiveDate::from_ymd_opt(2026, 12, 10)
            .unwrap()
            .and_hms_opt(2, 0, 0)
            .unwrap();
        let local_ms = naive_utc_to_millis(local_ts);
        storage
            .push_update("doc-off", &payload, local_ms)
            .await
            .unwrap();
        // 03:00+02:00 == 01:00Z < 02:00Z, so doc-off has an unpushed local update.
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, pushed_clock) \
             VALUES ($1, 'doc-off', '2026-12-10T03:00:00+02:00')",
        )
        .bind(&peer)
        .execute(&storage.pool)
        .await
        .unwrap();

        let summary = storage
            .quarantine_unpushed_updates_for_revoked_scope(
                &alice,
                "ws-off",
                &[],
                &cipher,
                [0x44; 24],
                local_ms + 1_000,
            )
            .await
            .unwrap();
        assert_eq!(summary.quarantined_doc_ids, vec!["doc-off"]);
        assert_eq!(summary.quarantined_update_rows, 1);
        assert!(storage.get_doc_updates("doc-off").await.unwrap().is_empty());
        assert_eq!(
            storage
                .list_quarantined_docs_for_scope(&alice)
                .await
                .unwrap()
                .len(),
            1
        );
    }
}
