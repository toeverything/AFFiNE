//! The blob sync of a Web Desktop replica over its IndexedDB store.
//!
//! The replica store keeps each blob in `blobs` and `blobData` and its upload state for the
//! server in `blobSync`, as `0.27.5` `IndexedDBBlobStorage` and `IndexedDBBlobSyncStorage` do.
//! A blob of this device goes to the store with an unconfirmed upload row, a blob from the
//! server with a confirmed one, and a receipt confirms the row. A replica that opens takes the
//! unconfirmed rows back into its upload queue, and a document that refers to a blob reads it
//! from the store before it asks the server.

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use affine_client::{
    WorkspaceSession,
    space_sync::{
        BlobPrefetchPolicy, LocalBlobReader, MOBILE_WEB_RECENT_DOC_LIMIT, NetworkMetering,
        PendingBlobWriteBatch, extract_image_blob_keys_from_updates_v1, sniff_blob_mime,
    },
};
use js_sys::{Array, Object, Reflect, Uint8Array};
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;

use crate::socket::WorkspaceIo;

#[wasm_bindgen]
extern "C" {
    /// The bytes of a live blob of the store, or `null`.
    #[wasm_bindgen(method, catch, js_name = readBlob)]
    fn read_blob(this: &WorkspaceIo, key: &str) -> Result<js_sys::Promise, JsValue>;

    /// `[key, mime, bytes]` of each blob of the store that the server has not confirmed.
    #[wasm_bindgen(method, catch, js_name = pendingBlobUploads)]
    fn pending_blob_uploads(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = blobUploadRevision)]
    fn blob_upload_revision(this: &WorkspaceIo) -> Result<u32, JsValue>;

    #[wasm_bindgen(method, catch, js_name = blobCatalogRevision)]
    fn blob_catalog_revision(this: &WorkspaceIo) -> Result<u32, JsValue>;

    #[wasm_bindgen(method, catch, js_name = listBlobSizes)]
    fn list_blob_sizes(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = writePrefetchedBlobs)]
    fn write_prefetched_blobs(
        this: &WorkspaceIo,
        blobs: &Array,
    ) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = readDocFramesBatch)]
    fn read_doc_frames_batch(
        this: &WorkspaceIo,
        doc_ids: &Array,
    ) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = estimateStorageQuota)]
    fn estimate_storage_quota(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, js_name = committedWrites)]
    pub(crate) fn committed_writes(this: &WorkspaceIo) -> u32;

    #[wasm_bindgen(method, js_name = pendingWrites)]
    pub(crate) fn pending_writes(this: &WorkspaceIo) -> u32;
}

/// The blobs of the IndexedDB store of a replica.
pub(crate) struct StoredBlobs(pub WorkspaceIo);

impl LocalBlobReader for StoredBlobs {
    fn read_blob<'a>(
        &'a mut self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
        let read = self.0.read_blob(key);
        Box::pin(async move {
            let bytes = JsFuture::from(read.ok()?).await.ok()?;
            bytes
                .dyn_into::<Uint8Array>()
                .ok()
                .map(|bytes| bytes.to_vec())
        })
    }
}

/// Take the unconfirmed uploads of the store back into the upload queue of `session`.
pub(crate) async fn restore_pending_uploads(
    io: &WorkspaceIo,
    session: &Mutex<WorkspaceSession>,
    now: i64,
) {
    let Ok(read) = io.pending_blob_uploads() else {
        return;
    };
    if let Ok(rows) = JsFuture::from(read).await {
        restore_rows(rows, session, now);
    }
}

fn restore_rows(rows: JsValue, session: &Mutex<WorkspaceSession>, now: i64) {
    let Ok(rows) = rows.dyn_into::<Array>() else {
        return;
    };
    let Ok(mut session) = session.lock() else {
        return;
    };
    for row in rows.iter() {
        let Ok(row) = row.dyn_into::<Array>() else {
            continue;
        };
        if let (Some(key), Some(mime), Ok(bytes)) = (
            row.get(0).as_string(),
            row.get(1).as_string(),
            row.get(2).dyn_into::<Uint8Array>(),
        ) {
            session.restore_pending_upload(&key, &mime, bytes.to_vec(), now);
        }
    }
}

/// Read pending uploads after the lease changes or another tab writes blobs.
#[derive(Default)]
pub(crate) struct PendingUploads {
    revision: Option<u32>,
    running: Option<(u32, JsFuture)>,
}

impl PendingUploads {
    pub fn poll(
        &mut self,
        io: &WorkspaceIo,
        session: &Mutex<WorkspaceSession>,
        waker: &Waker,
        now: i64,
    ) {
        if self.running.is_none()
            && let Ok(revision) = io.blob_upload_revision()
            && self.revision != Some(revision)
            && let Ok(read) = io.pending_blob_uploads()
        {
            self.running = Some((revision, JsFuture::from(read)));
        }
        if let Some((revision, read)) = self.running.as_mut()
            && let Poll::Ready(result) = Pin::new(read).poll(&mut Context::from_waker(waker))
        {
            if let Ok(rows) = result {
                restore_rows(rows, session, now);
                self.revision = Some(*revision);
            }
            self.running = None;
        }
    }
}

fn blob_op(key: &str, mime: &str, bytes: &Arc<Vec<u8>>, uploaded: bool) -> JsValue {
    let op = Object::new();
    let _ = Reflect::set(&op, &"blobKey".into(), &key.into());
    let _ = Reflect::set(&op, &"data".into(), &Uint8Array::from(bytes.as_slice()));
    let _ = Reflect::set(&op, &"mime".into(), &mime.into());
    let _ = Reflect::set(
        &op,
        &"blobSync".into(),
        &(if uploaded { "uploaded" } else { "pending" }).into(),
    );
    op.into()
}

/// Take mandatory pending blob writes as an in-flight batch and push their IndexedDB operations
/// onto `ops`. Background prefetched images are persisted independently via `writePrefetchedBlobs`
/// so quota failures never block the mandatory `docWrites` FIFO.
pub(crate) fn take_blob_write_ops(
    session: &mut WorkspaceSession,
    ops: &Array,
) -> PendingBlobWriteBatch {
    let batch = session.begin_mandatory_blob_writes();
    if !batch.is_empty() {
        for (key, mime, bytes) in &batch.local_blobs {
            ops.push(&blob_op(key, mime, bytes, false));
        }
        for (key, bytes) in &batch.fetched_blobs {
            ops.push(&blob_op(key, sniff_blob_mime(bytes), bytes, true));
        }
        for (key, uploaded_at) in &batch.receipts {
            let op = Object::new();
            let _ = Reflect::set(&op, &"blobReceipt".into(), &key.into());
            let _ = Reflect::set(&op, &"uploadedAt".into(), &(*uploaded_at as f64).into());
            ops.push(&op);
        }
    }
    batch
}

const WEB_QUOTA_RECHECK_STEP_BYTES: u64 = 32 * 1024 * 1024;
const WEB_QUOTA_LOW_RECHECK_MS: f64 = 60_000.0;

/// Configure Web Desktop prefetch policy on `session`.
/// Starts with storage quota unconfirmed (`false`) until the initial `storage.estimate()` settles.
pub(crate) fn configure_web_prefetch(session: &mut WorkspaceSession) {
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::web_desktop());
    session.set_network_metering(read_browser_network_metering());
    session.set_storage_quota_allows_prefetch(false);
}

fn read_browser_network_metering() -> NetworkMetering {
    let Ok(navigator) = Reflect::get(&js_sys::global(), &JsValue::from_str("navigator")) else {
        return NetworkMetering::Unknown;
    };
    let online = Reflect::get(&navigator, &JsValue::from_str("onLine"))
        .ok()
        .and_then(|v| v.as_bool());
    let conn = Reflect::get(&navigator, &JsValue::from_str("connection"))
        .ok()
        .filter(|v| !v.is_undefined() && !v.is_null());
    let (has_connection, save_data, effective_type) = match conn {
        Some(conn) => {
            let save_data = Reflect::get(&conn, &JsValue::from_str("saveData"))
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let effective = Reflect::get(&conn, &JsValue::from_str("effectiveType"))
                .ok()
                .and_then(|v| v.as_string());
            (true, save_data, effective)
        }
        None => (false, false, None),
    };
    crate::evaluate_web_network_metering(
        online,
        has_connection,
        save_data,
        effective_type.as_deref(),
    )
}

/// Async Web Desktop prefetch catalog seeder, bounded cold-start doc scanner (`Favorites +
/// Recent 20`), and `storage.estimate()` guard.
/// Network `online`/`offline`/`connection.change` events wake the host via `cloud.js`.
#[derive(Default)]
pub(crate) struct WebPrefetchGuards {
    catalog_seed: Option<(Option<u32>, JsFuture)>,
    catalog_revision: Option<u32>,
    cold_scan: Option<(Vec<String>, JsFuture)>,
    prefetch_persist: Option<(Vec<(String, Arc<Vec<u8>>)>, JsFuture)>,
    quota_check: Option<JsFuture>,
    quota_checked_bytes: Option<u64>,
    quota_last_check_ms: f64,
    quota_allows: Option<bool>,
}

impl WebPrefetchGuards {
    pub(crate) fn poll(
        &mut self,
        io: &WorkspaceIo,
        session: &Mutex<WorkspaceSession>,
        waker: &Waker,
    ) {
        let metering = read_browser_network_metering();
        let io_catalog_rev = io.blob_catalog_revision().ok();
        let (catalog_bytes, catalog_seeded, unindexed_ids) = {
            let Ok(mut guard) = session.lock() else {
                return;
            };
            guard.set_network_metering(metering);
            let bytes = guard.local_blob_catalog_bytes();
            let seeded = guard.is_local_blob_catalog_seeded();
            let ids = if self.cold_scan.is_none() {
                guard.unindexed_prefetch_doc_ids(MOBILE_WEB_RECENT_DOC_LIMIT + 64)
            } else {
                Vec::new()
            };
            (bytes, seeded, ids)
        };

        // 1. Seed/refresh LocalBlobCatalog from IDB `'blobs'` metadata store (never `'blobData'`).
        let needs_seed = !catalog_seeded
            || (io_catalog_rev.is_some() && self.catalog_revision != io_catalog_rev);
        if needs_seed
            && self.catalog_seed.is_none()
            && let Ok(promise) = io.list_blob_sizes()
        {
            self.catalog_seed = Some((io_catalog_rev, JsFuture::from(promise)));
        }
        if let Some((rev, fut)) = self.catalog_seed.as_mut()
            && let Poll::Ready(res) = Pin::new(fut).poll(&mut Context::from_waker(waker))
        {
            let rev = *rev;
            self.catalog_seed = None;
            if let Ok(rows) = res
                && let Ok(arr) = rows.dyn_into::<Array>()
                && let Ok(mut guard) = session.lock()
            {
                let mut entries = Vec::with_capacity(arr.length() as usize);
                for item in arr.iter() {
                    if let Ok(pair) = item.dyn_into::<Array>()
                        && let Some(key) = pair.get(0).as_string()
                    {
                        let size = pair.get(1).as_f64().unwrap_or(0.0).max(0.0) as u64;
                        entries.push((key, size));
                    }
                }
                guard.replace_local_blob_catalog(entries);
                self.catalog_revision = rev;
                waker.wake_by_ref();
            }
        }

        // 2. Scan ONLY Favorites + Recent 20 unindexed docs off-lock (no one-shot dead latch).
        if self.cold_scan.is_none() && !unindexed_ids.is_empty() {
            let js_ids = Array::new();
            for id in &unindexed_ids {
                js_ids.push(&JsValue::from_str(id));
            }
            if let Ok(promise) = io.read_doc_frames_batch(&js_ids) {
                self.cold_scan = Some((unindexed_ids, JsFuture::from(promise)));
            }
        }
        if let Some((_, fut)) = self.cold_scan.as_mut()
            && let Poll::Ready(res) = Pin::new(fut).poll(&mut Context::from_waker(waker))
        {
            let requested = self
                .cold_scan
                .take()
                .map(|(ids, _)| ids)
                .unwrap_or_default();
            if let Ok(rows) = res
                && let Ok(arr) = rows.dyn_into::<Array>()
            {
                let mut seen_docs = std::collections::BTreeSet::new();
                let mut extracted = Vec::with_capacity(arr.length() as usize);
                for item in arr.iter() {
                    if let Ok(pair) = item.dyn_into::<Array>()
                        && let Some(doc_id) = pair.get(0).as_string()
                        && let Ok(frames_arr) = pair.get(1).dyn_into::<Array>()
                    {
                        let buffers: Vec<Vec<u8>> = frames_arr
                            .iter()
                            .filter_map(|f| f.dyn_into::<Uint8Array>().ok().map(|u| u.to_vec()))
                            .collect();
                        if let Some(keys) = extract_image_blob_keys_from_updates_v1(
                            buffers.iter().map(Vec::as_slice),
                        ) {
                            seen_docs.insert(doc_id.clone());
                            extracted.push((doc_id, keys));
                        }
                    }
                }
                if let Ok(mut guard) = session.lock() {
                    for (doc_id, keys) in extracted {
                        guard.seed_cold_doc_image_blob_refs_if_absent(&doc_id, keys);
                    }
                    for doc_id in requested {
                        if !seen_docs.contains(&doc_id) {
                            guard.mark_doc_local_missing_checked(&doc_id);
                        }
                    }
                }
                waker.wake_by_ref();
            }
        }

        // 3. Storage quota estimate on open, every ~32 MiB persisted, or periodically when low.
        let now_ms = js_sys::Date::now();
        let needs_quota = self.quota_checked_bytes.is_none_or(|prev| {
            catalog_bytes.saturating_sub(prev) >= WEB_QUOTA_RECHECK_STEP_BYTES
                || (self.quota_allows == Some(false)
                    && (now_ms - self.quota_last_check_ms) >= WEB_QUOTA_LOW_RECHECK_MS)
        });
        if needs_quota
            && self.quota_check.is_none()
            && let Ok(promise) = io.estimate_storage_quota()
        {
            self.quota_check = Some(JsFuture::from(promise));
        }
        if let Some(fut) = self.quota_check.as_mut()
            && let Poll::Ready(res) = Pin::new(fut).poll(&mut Context::from_waker(waker))
        {
            self.quota_check = None;
            self.quota_checked_bytes = Some(catalog_bytes);
            self.quota_last_check_ms = now_ms;
            let allows = match res.ok().and_then(|v| v.dyn_into::<Array>().ok()) {
                Some(pair) if pair.length() >= 2 => {
                    let usage = pair.get(0).as_f64().unwrap_or(0.0).max(0.0) as u64;
                    let quota = pair.get(1).as_f64().unwrap_or(0.0).max(0.0) as u64;
                    crate::evaluate_web_storage_quota(usage, quota)
                }
                _ => true,
            };
            self.quota_allows = Some(allows);
            if let Ok(mut guard) = session.lock() {
                guard.set_storage_quota_allows_prefetch(allows);
            }
            if allows {
                waker.wake_by_ref();
            }
        }

        // 4. Independent best-effort persistence for PrefetchStaging (never blocks docWrites FIFO).
        if self.prefetch_persist.is_none()
            && let Ok(mut guard) = session.lock()
        {
            let batch = guard.begin_prefetch_blob_persists();
            if !batch.is_empty() {
                let js_blobs = Array::new();
                for (key, bytes) in &batch {
                    let obj = Object::new();
                    let _ = Reflect::set(&obj, &"key".into(), &key.into());
                    let _ = Reflect::set(&obj, &"mime".into(), &sniff_blob_mime(bytes).into());
                    let _ = Reflect::set(&obj, &"data".into(), &Uint8Array::from(bytes.as_slice()));
                    js_blobs.push(&obj);
                }
                if let Ok(promise) = io.write_prefetched_blobs(&js_blobs) {
                    self.prefetch_persist = Some((batch, JsFuture::from(promise)));
                } else {
                    guard.discard_prefetch_blob_persists(&batch);
                }
            }
        }
        if let Some((_, fut)) = self.prefetch_persist.as_mut()
            && let Poll::Ready(res) = Pin::new(fut).poll(&mut Context::from_waker(waker))
        {
            let batch = self
                .prefetch_persist
                .take()
                .map(|(b, _)| b)
                .unwrap_or_default();
            let mut written_keys = std::collections::BTreeSet::new();
            let mut skipped_keys = std::collections::BTreeSet::new();
            let mut quota_exceeded = false;
            if let Ok(val) = res {
                if let Ok(arr) =
                    Reflect::get(&val, &"written".into()).and_then(|v| v.dyn_into::<Array>())
                {
                    for k in arr.iter().filter_map(|v| v.as_string()) {
                        written_keys.insert(k);
                    }
                }
                if let Ok(arr) =
                    Reflect::get(&val, &"skipped".into()).and_then(|v| v.dyn_into::<Array>())
                {
                    for k in arr.iter().filter_map(|v| v.as_string()) {
                        skipped_keys.insert(k);
                    }
                }
                quota_exceeded = Reflect::get(&val, &"quotaExceeded".into())
                    .ok()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            }
            let mut written_pairs = Vec::new();
            let mut dropped_pairs = Vec::new();
            for pair in batch {
                if written_keys.contains(&pair.0) {
                    written_pairs.push(pair);
                } else {
                    dropped_pairs.push(pair);
                }
            }
            if let Ok(mut guard) = session.lock() {
                if !written_pairs.is_empty() {
                    guard.confirm_prefetch_blob_persists(&written_pairs);
                }
                if !dropped_pairs.is_empty() {
                    guard.discard_prefetch_blob_persists_at(&dropped_pairs, now_ms as i64);
                }
                for key in &skipped_keys {
                    guard.record_local_blob_deleted(key);
                }
                if quota_exceeded {
                    self.quota_allows = Some(false);
                    self.quota_last_check_ms = now_ms;
                    guard.set_storage_quota_allows_prefetch(false);
                }
            }
            if !written_pairs.is_empty() {
                waker.wake_by_ref();
            }
        }
    }
}
