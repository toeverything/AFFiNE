//! Imported media of the shell that the bridge writes to SQLite.

#[cfg(not(target_family = "wasm"))]
use affine_client::{
    ClientError, ClientResult, SqliteSyncHost, SqliteWorkspaceStore,
    doc_sync::SyncWake,
    space_sync::{
        BlobPrefetchPolicy, BlobPrewarmBudget, BlobSyncAccess, BlobSyncQueue,
        LocalBlobBatchOutcome, LocalBlobBatchReader, LocalBlobPrewarmPlan, LocalBlobReader,
        MOBILE_FETCHED_BLOB_BUDGET_BYTES, MOBILE_WEB_RECENT_DOC_LIMIT, NetworkMetering,
        extract_image_blob_keys_from_updates_v1, read_sqlite_blobs_batch_bounded, sniff_blob_mime,
        tick_waker,
    },
};
#[cfg(not(target_family = "wasm"))]
use std::{
    collections::BTreeSet,
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    task::Waker,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use super::MobileWorkspaceBridge;
use crate::state::WorkspaceData;

impl MobileWorkspaceBridge {
    /// Replace a mounted mobile editor's synced blobs with only the current document's live blobs.
    ///
    /// For store-backed workspaces this filters `ws.local_blobs()` to keys referenced by `doc_id`
    /// so evicted or other-page `Arc<Vec<u8>>` handles are released immediately on page switch.
    pub(crate) fn sync_doc_local_blobs(
        doc_state: &mut playground::room_client::DocState,
        doc_id: &str,
        ws: &WorkspaceData,
    ) {
        let entries: HashMap<String, Arc<Vec<u8>>> = if ws.store_backed {
            let keys = doc_state
                .workspace
                .page(doc_id)
                .and_then(|page| page.read_page_snapshot_arc().ok())
                .map(|snapshot| affine_client::space_sync::snapshot_blob_keys(&snapshot))
                .unwrap_or_default();
            keys.into_iter()
                .filter_map(|key| {
                    ws.local_blobs()
                        .get(&key)
                        .map(|blob| (key, Arc::clone(&blob.bytes)))
                })
                .collect()
        } else {
            ws.local_blobs()
                .iter()
                .map(|(key, blob)| (key.clone(), Arc::clone(&blob.bytes)))
                .collect()
        };
        doc_state.blobs.replace_synced(entries);
    }

    /// Prewarm local cached blobs for `doc_id` from SQLite off-lock before first-frame editor render.
    /// When `pin_as_visible` is true, pins `doc_id` (and sets it foreground) right before committing
    /// so tight byte budgets evict the outgoing document instead of the incoming target, and prunes
    /// evicted keys from `workspace.local_blobs`.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn prewarm_doc_off_lock(
        weak: Option<&Weak<Mutex<Self>>>,
        workspace: &mut WorkspaceData,
        doc_id: &str,
        pin_as_visible: bool,
    ) -> Vec<(String, Arc<Vec<u8>>)> {
        let Some(shared) = weak.and_then(Weak::upgrade) else {
            return Vec::new();
        };
        let budget = BlobPrewarmBudget::default();
        let plan = {
            let Ok(mut bridge) = shared.try_lock() else {
                return Vec::new();
            };
            if !bridge.is_for(workspace) {
                return Vec::new();
            }
            let keys: Vec<String> = bridge
                .session
                .missing_blobs(Some(doc_id))
                .into_keys()
                .collect();
            if keys.is_empty() {
                return Vec::new();
            }
            bridge.session.prepare_local_blob_prewarm(&keys, &budget)
        };
        let outcome = if plan.needs_disk_read() {
            plan.execute(&budget)
        } else {
            LocalBlobBatchOutcome::default()
        };
        let Ok(mut bridge) = shared.try_lock() else {
            return Vec::new();
        };
        if !bridge.is_for(workspace) {
            return Vec::new();
        }
        if pin_as_visible {
            bridge.session.set_pinned_blob_docs([doc_id.to_owned()]);
            bridge
                .session
                .set_foreground_blob_doc(Some(doc_id.to_owned()));
        }
        let prewarmed = bridge
            .session
            .commit_local_blob_prewarm(plan, outcome, &budget);
        let mut added = Vec::new();
        for (key, bytes) in prewarmed.loaded {
            bridge.stored_blobs.insert(key.clone());
            if !workspace.local_blobs().contains_key(&key) {
                workspace.put_local_blob(&key, sniff_blob_mime(&bytes), bytes.clone());
                added.push((key, bytes));
            }
        }
        if pin_as_visible {
            workspace.local_blobs.retain(|key, _| {
                bridge.pending_blobs.contains_key(key)
                    || !bridge.stored_blobs.contains(key)
                    || bridge.session.displayable_blob(key).is_some()
            });
        }
        added
    }

    #[cfg(target_family = "wasm")]
    pub(crate) fn prewarm_doc_off_lock(
        _weak: Option<&Weak<Mutex<Self>>>,
        _workspace: &mut WorkspaceData,
        _doc_id: &str,
        _pin_as_visible: bool,
    ) -> Vec<(String, Arc<Vec<u8>>)> {
        Vec::new()
    }
}

#[cfg(not(target_family = "wasm"))]
struct SqliteBlobBatchReader(SqliteSyncHost);

#[cfg(not(target_family = "wasm"))]
impl LocalBlobBatchReader for SqliteBlobBatchReader {
    fn read_blobs_batch(
        &self,
        keys: &[String],
        budget: &BlobPrewarmBudget,
    ) -> LocalBlobBatchOutcome {
        self.0
            .save_local_with(|runtime, store| {
                Ok(runtime.block_on(read_sqlite_blobs_batch_bounded(store, keys, budget)))
            })
            .unwrap_or_default()
    }
}

#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
pub(super) struct CloudBlobUploads {
    restored: bool,
    written: BTreeSet<String>,
}

#[cfg(not(target_family = "wasm"))]
static MOBILE_NETWORK_HOST_EPOCH: AtomicU64 = AtomicU64::new(0);
#[cfg(not(target_family = "wasm"))]
static MOBILE_NETWORK_METERING: AtomicU8 = AtomicU8::new(0);

#[cfg(not(target_family = "wasm"))]
pub fn begin_mobile_network_host_epoch() -> u64 {
    let epoch = MOBILE_NETWORK_HOST_EPOCH.fetch_add(1, Ordering::AcqRel) + 1;
    MOBILE_NETWORK_METERING.store(0, Ordering::Release);
    epoch
}

#[cfg(not(target_family = "wasm"))]
pub fn end_mobile_network_host_epoch(epoch: u64) {
    if epoch != 0 && MOBILE_NETWORK_HOST_EPOCH.load(Ordering::Acquire) == epoch {
        MOBILE_NETWORK_METERING.store(0, Ordering::Release);
    }
}

#[cfg(not(target_family = "wasm"))]
pub fn set_mobile_network_metering_for_epoch(epoch: u64, metering: NetworkMetering) -> bool {
    if epoch == 0 || MOBILE_NETWORK_HOST_EPOCH.load(Ordering::Acquire) != epoch {
        return false;
    }
    let code = match metering {
        NetworkMetering::Unknown => 0,
        NetworkMetering::Unmetered => 1,
        NetworkMetering::Metered => 2,
    };
    MOBILE_NETWORK_METERING.swap(code, Ordering::AcqRel) != code
}

#[cfg(not(target_family = "wasm"))]
pub fn set_mobile_network_metering(metering: NetworkMetering) {
    let code = match metering {
        NetworkMetering::Unknown => 0,
        NetworkMetering::Unmetered => 1,
        NetworkMetering::Metered => 2,
    };
    MOBILE_NETWORK_METERING.store(code, Ordering::Release);
}

#[cfg(not(target_family = "wasm"))]
pub fn mobile_network_metering() -> NetworkMetering {
    match MOBILE_NETWORK_METERING.load(Ordering::Acquire) {
        1 => NetworkMetering::Unmetered,
        2 => NetworkMetering::Metered,
        _ => NetworkMetering::Unknown,
    }
}

#[cfg(not(target_family = "wasm"))]
type MobileColdScanBatch = (Vec<(String, Vec<String>)>, Vec<String>);

#[cfg(not(target_family = "wasm"))]
pub(crate) struct CloudBlobSync {
    queue: BlobSyncQueue,
    ports: crate::host_sync_bridge::CloudBlobPorts,
    waker: Waker,
    store: SqliteSyncHost,
    projected: Option<(String, u64, u64)>,
    prewarmed: Option<(String, u64, u64)>,
    evicted_since_take: bool,
    last_host_metering: NetworkMetering,
    prefetch_bootstrap_in_flight: Arc<AtomicBool>,
    prefetch_bootstrap_abort: Option<Box<dyn FnOnce() + Send>>,
    prefetch_catalog_ready: Arc<Mutex<Option<Vec<(String, u64)>>>>,
    prefetch_refs_ready: Arc<Mutex<Option<MobileColdScanBatch>>>,
}

#[cfg(not(target_family = "wasm"))]
impl Drop for CloudBlobSync {
    fn drop(&mut self) {
        if let Some(abort) = self.prefetch_bootstrap_abort.take() {
            abort();
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl CloudBlobSync {
    pub(crate) fn batch_reader(host: SqliteSyncHost) -> Arc<dyn LocalBlobBatchReader> {
        Arc::new(SqliteBlobBatchReader(host))
    }

    pub(crate) fn take_evicted(&mut self) -> bool {
        std::mem::take(&mut self.evicted_since_take)
    }

    pub(crate) fn new(
        ports: crate::host_sync_bridge::CloudBlobPorts,
        wake: SyncWake,
        store: SqliteSyncHost,
    ) -> Self {
        Self {
            queue: BlobSyncQueue::new(),
            ports,
            waker: tick_waker(wake),
            store,
            projected: None,
            prewarmed: None,
            evicted_since_take: false,
            last_host_metering: NetworkMetering::Unknown,
            prefetch_bootstrap_in_flight: Arc::new(AtomicBool::new(false)),
            prefetch_bootstrap_abort: None,
            prefetch_catalog_ready: Arc::new(Mutex::new(None)),
            prefetch_refs_ready: Arc::new(Mutex::new(None)),
        }
    }

    /// Advance the pass. A new receipt or download needs a SQLite flush.
    pub(crate) fn poll(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        access: BlobSyncAccess,
        visible: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let session_ref = bridge.session_mut();
        if session_ref.fetched_blob_budget() > MOBILE_FETCHED_BLOB_BUDGET_BYTES {
            session_ref.set_fetched_blob_budget(MOBILE_FETCHED_BLOB_BUDGET_BYTES);
        }
        if !session_ref.blob_prefetch_policy().enabled {
            session_ref.set_blob_prefetch_policy(BlobPrefetchPolicy::mobile());
        }
        let host_metering = mobile_network_metering();
        if host_metering != self.last_host_metering {
            session_ref.set_network_metering(host_metering);
            self.last_host_metering = host_metering;
        }
        if let Some(sizes) = self
            .prefetch_catalog_ready
            .lock()
            .ok()
            .and_then(|mut g| g.take())
        {
            session_ref.seed_local_blob_catalog(sizes);
        }
        if let Some((refs, missing)) = self
            .prefetch_refs_ready
            .lock()
            .ok()
            .and_then(|mut g| g.take())
        {
            for (doc_id, keys) in refs {
                session_ref.seed_cold_doc_image_blob_refs_if_absent(&doc_id, keys);
            }
            for doc_id in missing {
                session_ref.mark_doc_local_missing_checked(&doc_id);
            }
        }
        let needs_catalog = !session_ref.is_local_blob_catalog_seeded();
        if session_ref.allows_blob_prefetch()
            && !self.prefetch_bootstrap_in_flight.load(Ordering::Acquire)
        {
            let doc_ids = session_ref.unindexed_prefetch_doc_ids(MOBILE_WEB_RECENT_DOC_LIMIT + 32);
            if (needs_catalog || !doc_ids.is_empty())
                && self
                    .prefetch_bootstrap_in_flight
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let (ws_store, runtime) = self.store.clone_store_and_runtime();
                let catalog_slot = self.prefetch_catalog_ready.clone();
                let refs_slot = self.prefetch_refs_ready.clone();
                let in_flight = self.prefetch_bootstrap_in_flight.clone();
                let waker = self.waker.clone();
                let handle = runtime.spawn(async move {
                    if needs_catalog
                        && let Ok(sizes) = ws_store.storage().list_active_blob_sizes().await
                        && let Ok(mut guard) = catalog_slot.lock()
                    {
                        *guard = Some(sizes);
                    }
                    if !doc_ids.is_empty()
                        && let Ok(docs) = ws_store.storage().get_docs_readonly_batch(&doc_ids).await
                    {
                        let mut extracted = Vec::with_capacity(doc_ids.len());
                        let mut missing = Vec::new();
                        for doc_id in doc_ids {
                            if let Some(record) = docs.get(&doc_id)
                                && let Some(keys) =
                                    extract_image_blob_keys_from_updates_v1([record.bin.as_slice()])
                            {
                                extracted.push((doc_id, keys));
                            } else {
                                missing.push(doc_id);
                            }
                        }
                        if let Ok(mut guard) = refs_slot.lock() {
                            *guard = Some((extracted, missing));
                        }
                    }
                    in_flight.store(false, Ordering::Release);
                    waker.wake();
                });
                self.prefetch_bootstrap_abort = Some(Box::new(move || handle.abort()));
            }
        }
        if let Some(doc) = visible {
            session_ref.set_pinned_blob_docs([doc.to_owned()]);
        } else {
            session_ref.set_pinned_blob_docs(std::iter::empty());
        }
        let session = Mutex::new(session_ref);
        let report = self.queue.poll_visible(
            &session,
            access,
            visible,
            || ((self.ports)(), Box::new(StoredBlobs(self.store.clone()))),
            &self.waker,
            now_ms,
        )?;
        Ok(report.is_some_and(|report| {
            !report.uploaded.is_empty()
                || !report.fetched.is_empty()
                || !report.prefetched.is_empty()
        }))
    }

    /// Capture an off-lock prewarm plan for `doc_id`, deduplicated by `(doc_id, doc_rev, fetched_rev)`
    /// so idle timer ticks never re-read SQLite for missing, in-flight, or oversized blobs.
    pub(crate) fn prepare_visible_prewarm(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        doc_id: &str,
    ) -> Option<LocalBlobPrewarmPlan> {
        let doc_rev = bridge.session.doc_revision(doc_id)?;
        let fetched_rev = bridge.session.fetched_blob_revision();
        if self.prewarmed.as_ref().is_some_and(|(id, rev, fetched)| {
            id == doc_id && *rev == doc_rev && *fetched == fetched_rev
        }) {
            return None;
        }
        self.prewarmed = Some((doc_id.to_owned(), doc_rev, fetched_rev));
        let keys: Vec<String> = bridge
            .session
            .missing_blobs(Some(doc_id))
            .into_keys()
            .collect();
        if keys.is_empty() {
            return None;
        }
        let plan = bridge
            .session
            .prepare_local_blob_prewarm(&keys, &BlobPrewarmBudget::default());
        plan.needs_disk_read().then_some(plan)
    }

    /// Commit an off-lock prewarm outcome into `bridge` and `workspace.local_blobs`.
    pub(crate) fn commit_visible_prewarm(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        workspace: &mut WorkspaceData,
        doc_id: &str,
        plan: LocalBlobPrewarmPlan,
        outcome: LocalBlobBatchOutcome,
    ) -> Vec<(String, Arc<Vec<u8>>)> {
        bridge.session.set_pinned_blob_docs([doc_id.to_owned()]);
        bridge
            .session
            .set_foreground_blob_doc(Some(doc_id.to_owned()));
        let prewarmed =
            bridge
                .session
                .commit_local_blob_prewarm(plan, outcome, &BlobPrewarmBudget::default());
        if let Some(doc_rev) = bridge.session.doc_revision(doc_id) {
            self.prewarmed = Some((
                doc_id.to_owned(),
                doc_rev,
                bridge.session.fetched_blob_revision(),
            ));
        }
        let mut added = Vec::new();
        for (key, bytes) in prewarmed.loaded {
            bridge.stored_blobs.insert(key.clone());
            if !workspace.local_blobs().contains_key(&key) {
                workspace.put_local_blob(&key, sniff_blob_mime(&bytes), bytes.clone());
                added.push((key, bytes));
            }
        }
        let before = workspace.local_blobs.len();
        workspace.local_blobs.retain(|key, _| {
            bridge.pending_blobs.contains_key(key)
                || !bridge.stored_blobs.contains(key)
                || bridge.session.displayable_blob(key).is_some()
        });
        self.evicted_since_take |= workspace.local_blobs.len() != before;
        added
    }

    /// Keep persisted bytes available to the editor and release `local_blobs` `Arc`s evicted
    /// from `FetchedBlobs` so unique memory usage stays within the Mobile byte budget.
    pub(crate) fn project(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        workspace: &mut WorkspaceData,
        visible: Option<&str>,
    ) -> Vec<(String, Arc<Vec<u8>>)> {
        let session = &mut bridge.session;
        if session.fetched_blob_budget() > MOBILE_FETCHED_BLOB_BUDGET_BYTES {
            session.set_fetched_blob_budget(MOBILE_FETCHED_BLOB_BUDGET_BYTES);
        }
        let Some((doc, rev)) = visible.and_then(|doc| Some((doc, session.doc_revision(doc)?)))
        else {
            session.set_pinned_blob_docs(std::iter::empty());
            self.projected = None;
            let before = workspace.local_blobs.len();
            workspace.local_blobs.retain(|key, _| {
                bridge.pending_blobs.contains_key(key)
                    || !bridge.stored_blobs.contains(key)
                    || session.displayable_blob(key).is_some()
            });
            self.evicted_since_take |= workspace.local_blobs.len() != before;
            return Vec::new();
        };
        let fetched = session.fetched_blob_revision();
        if self
            .projected
            .as_ref()
            .is_some_and(|(id, seen, blobs)| id == doc && *seen == rev && *blobs == fetched)
        {
            return Vec::new();
        }
        self.projected = Some((doc.to_owned(), rev, fetched));
        session.set_pinned_blob_docs([doc.to_owned()]);
        let displayable = session.displayable_doc_blobs(doc);
        let visible_keys: BTreeSet<&str> = displayable.iter().map(|(k, _)| k.as_str()).collect();
        let before = workspace.local_blobs.len();
        // Synchronously drop `local_blobs` Arcs that were evicted from `FetchedBlobs` so they
        // cannot bypass the Mobile 32 MiB byte budget.
        workspace.local_blobs.retain(|key, _| {
            visible_keys.contains(key.as_str())
                || bridge.pending_blobs.contains_key(key)
                || !bridge.stored_blobs.contains(key)
                || session.displayable_blob(key).is_some()
        });
        self.evicted_since_take |= workspace.local_blobs.len() != before;
        let mut added = Vec::new();
        for (key, bytes) in displayable {
            bridge.stored_blobs.insert(key.clone());
            if !workspace.local_blobs().contains_key(&key) {
                workspace.put_local_blob(&key, sniff_blob_mime(&bytes), bytes.clone());
                added.push((key, bytes));
            }
        }
        added
    }
}

/// Unique buffer byte total across `session.fetched_blobs` and `workspace.local_blobs`.
/// Shared `Arc<Vec<u8>>` pointers are counted once.
#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) fn unique_mobile_blob_bytes(
    session: &affine_client::WorkspaceSession,
    workspace: &WorkspaceData,
) -> usize {
    let mut seen: std::collections::HashSet<*const Vec<u8>> = std::collections::HashSet::new();
    let mut total = 0usize;
    for (_, bytes) in session.fetched_blobs() {
        if seen.insert(Arc::as_ptr(bytes)) {
            total = total.saturating_add(bytes.len());
        }
    }
    for blob in workspace.local_blobs().values() {
        if seen.insert(Arc::as_ptr(&blob.bytes)) {
            total = total.saturating_add(blob.bytes.len());
        }
    }
    total
}

#[cfg(not(target_family = "wasm"))]
struct StoredBlobs(SqliteSyncHost);

#[cfg(not(target_family = "wasm"))]
impl LocalBlobReader for StoredBlobs {
    fn read_blob<'a>(
        &'a mut self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
        Box::pin(async move { self.0.read_blob(key).await.ok().flatten() })
    }
}

impl MobileWorkspaceBridge {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn enable_blob_sync(&mut self) {
        self.cloud_blob_uploads = Some(CloudBlobUploads::default());
    }

    /// Zero-copy project blobs queued into `self.session` by onboarding seeding into
    /// `ws.local_blobs` and mark them in `stored_blobs` so `queue_local_blobs` does not
    /// duplicate them into `pending_blobs`.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn project_seeded_session_blobs(&mut self, ws: &mut WorkspaceData) {
        let keys: Vec<String> = self
            .session
            .unpersisted_blob_keys()
            .map(str::to_owned)
            .collect();
        for key in keys {
            if let Some(bytes) = self.session.displayable_blob(&key) {
                let mime = self
                    .session
                    .blob_record(&key)
                    .map(|rec| rec.mime_type.as_str())
                    .unwrap_or_else(|| sniff_blob_mime(&bytes));
                self.stored_blobs.insert(key.clone());
                if !ws.local_blobs().contains_key(&key) {
                    ws.put_local_blob(&key, mime, bytes);
                }
            }
        }
    }

    /// Queue the imported media of `ws` that SQLite does not hold yet.
    pub(crate) fn queue_local_blobs(&mut self, ws: &WorkspaceData) {
        for (key, blob) in ws.local_blobs() {
            if !self.stored_blobs.contains(key) && !self.pending_blobs.contains_key(key) {
                self.pending_blobs.insert(
                    key.clone(),
                    affine_client::enable_cloud::SourceBlob {
                        mime: blob.mime.clone(),
                        bytes: blob.bytes.as_ref().clone(),
                    },
                );
            }
        }
    }

    /// Store the blob if it is new. The upload queue includes blobs without a peer receipt.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn persist_picked_blob(
        &mut self,
        host: &affine_client::SqliteSyncHost,
        record: &affine_client::IngestedBlobRecord,
        bytes: Arc<Vec<u8>>,
        peer: &str,
    ) -> ClientResult<bool> {
        if !self.session_allows_write() {
            return Err(affine_client::ClientError::Store(
                "workspace permission revoked".into(),
            ));
        }
        let awaiting_removal = self.rejected_picked_blobs.contains(&record.key);
        let size = bytes.len() as u64;
        let created = host.save_local_with(|runtime, store| {
            runtime.block_on(async {
                if store.storage().has_active_blob(&record.key).await? {
                    return Ok(awaiting_removal);
                }
                // Only a preview holds another reference to the bytes.
                let blob = affine_store::sqlite::SetBlob {
                    key: record.key.clone(),
                    data: Arc::unwrap_or_clone(bytes),
                    mime: record.mime_type.clone(),
                };
                store.storage().set_blob_for_peer(peer, blob).await?;
                Ok(true)
            })
        })?;
        if created {
            self.session
                .record_local_blob_present(record.key.clone(), size);
        }
        Ok(created)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn keep_picked_blob(&mut self, key: String) {
        self.rejected_picked_blobs.remove(&key);
        self.pending_blobs.remove(&key);
        if let Some(uploads) = &mut self.cloud_blob_uploads {
            uploads.written.insert(key.clone());
        }
        self.stored_blobs.insert(key);
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn discard_picked_blob(
        &mut self,
        host: &affine_client::SqliteSyncHost,
        key: String,
        now_ms: i64,
    ) {
        let discarded = host.save_local_with(|runtime, store| {
            runtime
                .block_on(store.storage().delete_blob(&key, true, now_ms))
                .map_err(ClientError::from)
        });
        if discarded.is_ok() {
            self.rejected_picked_blobs.remove(&key);
            self.session.record_local_blob_deleted(&key);
        } else {
            self.rejected_picked_blobs.insert(key);
        }
    }

    /// Write the queued media to SQLite. A blob that fails stays queued for the next write.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn store_pending_blobs(
        &mut self,
        store: &SqliteWorkspaceStore,
    ) -> ClientResult<()> {
        // Remove rejected blobs before a sync tick can list uploads.
        while let Some(key) = self.rejected_picked_blobs.first() {
            store.storage().delete_blob(key, true, 0).await?;
            let removed = self.rejected_picked_blobs.pop_first();
            if let Some(removed_key) = removed {
                self.session.record_local_blob_deleted(&removed_key);
            }
        }
        while let Some((key, blob)) = self.pending_blobs.pop_first() {
            let size = blob.bytes.len() as u64;
            let set = affine_store::sqlite::SetBlob {
                key: key.clone(),
                data: blob.bytes.clone(),
                mime: blob.mime.clone(),
            };
            if let Err(err) = store.storage().set_blob(set).await {
                self.pending_blobs.insert(key, blob);
                return Err(ClientError::Store(err.to_string()));
            }
            if let Some(uploads) = &mut self.cloud_blob_uploads {
                uploads.written.insert(key.clone());
            }
            self.stored_blobs.insert(key.clone());
            self.session.record_local_blob_present(key, size);
        }
        Ok(())
    }

    /// Restore the durable queue on mount. Then read only the files that this mount added.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn restore_blob_uploads(
        &mut self,
        store: &SqliteWorkspaceStore,
        now_ms: i64,
    ) -> ClientResult<()> {
        let Some(uploads) = &mut self.cloud_blob_uploads else {
            return Ok(());
        };
        if !uploads.restored {
            store
                .restore_pending_blob_uploads(&mut self.session, now_ms)
                .await?;
            uploads.restored = true;
            uploads.written.clear();
        } else if !uploads.written.is_empty() {
            let server = self.session.auth().server_id();
            let address = self.session.doc_address(self.session.space_id());
            let peer = affine_store::sqlite::resolve_peer_key(
                address.as_ref().map(|address| &address.scope),
                None,
                server,
            );
            while let Some(key) = uploads.written.first() {
                if self.session.displayable_blob(key).is_none()
                    && store
                        .storage()
                        .get_blob_uploaded_at(&peer, key)
                        .await?
                        .is_none()
                    && let Some(blob) = store.get_blob(key).await?
                {
                    self.session
                        .restore_pending_upload(key, &blob.mime, blob.data, now_ms);
                }
                uploads.written.pop_first();
            }
        }
        Ok(())
    }

    /// Write the queued media and the session mutations to SQLite.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn commit_to_store(
        &mut self,
        store: &SqliteWorkspaceStore,
        now_ms: i64,
    ) -> ClientResult<usize> {
        self.store_pending_blobs(store).await?;
        store
            .flush_session_mutations_noting(&mut self.session, None, now_ms, &mut self.written_docs)
            .await
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use affine_client::{
        EditorDocMode, HostKind, SqliteWorkspaceStore,
        doc_sync::SyncWake,
        remote::{AuthorizedBlobSource, BlobPort, BlobReceipt, RemoteError, RemoteFuture},
    };
    use affine_store::{AccountScope, blob::compute_blob_key, sqlite::SetBlob};
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
    use ui_i18n::Locale;

    use super::*;
    use crate::workspace_bridge::MobileWorkspaceBridge;

    struct NoopBlobPort;

    impl BlobPort for NoopBlobPort {
        fn upload<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Vec<u8>,
        ) -> RemoteFuture<'a, BlobReceipt> {
            Box::pin(async { Err(RemoteError::TransientNetwork) })
        }

        fn download<'a>(
            &'a mut self,
            _: &'a AuthorizedBlobSource,
            _: &'a str,
        ) -> RemoteFuture<'a, Vec<u8>> {
            Box::pin(async { Err(RemoteError::TransientNetwork) })
        }

        fn delete<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, BlobReceipt> {
            Box::pin(async { Err(RemoteError::TransientNetwork) })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mobile_project_releases_evicted_local_blobs_arc_and_prewarms_batch_from_sqlite() {
        let store = Arc::new(
            SqliteWorkspaceStore::open_in_memory("ws-mobile-blobs")
                .await
                .unwrap(),
        );
        let mut session = store
            .load_workspace_session(
                "alice",
                1,
                HostKind::Native,
                "cloud",
                "https://app.affine.pro",
                0,
            )
            .await
            .unwrap();
        let (doc_a, _) = session
            .create_document("Doc A", EditorDocMode::Page, None, 1)
            .unwrap();
        let (doc_b, _) = session
            .create_document("Doc B", EditorDocMode::Page, None, 2)
            .unwrap();

        let bytes_a = vec![1u8; 64];
        let bytes_b = vec![2u8; 64];
        let key_a = compute_blob_key(&bytes_a);
        let key_b = compute_blob_key(&bytes_b);
        store
            .storage()
            .set_blob(SetBlob {
                key: key_a.clone(),
                data: bytes_a.clone(),
                mime: "application/octet-stream".into(),
            })
            .await
            .unwrap();
        store
            .storage()
            .set_blob(SetBlob {
                key: key_b.clone(),
                data: bytes_b.clone(),
                mime: "application/octet-stream".into(),
            })
            .await
            .unwrap();

        // Add image references to doc_a and doc_b without keeping them as local upload sources.
        for (doc_id, key) in [(doc_a.id.as_str(), &key_a), (doc_b.id.as_str(), &key_b)] {
            let mut page = PageDocSession::new(doc_id, 24).unwrap();
            page.add_block(
                "page",
                BlockSpec::Page {
                    title: doc_id.into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("page"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "image",
                BlockSpec::Image {
                    source_id: key.clone(),
                    caption: String::new(),
                    width: 1.0,
                    height: 1.0,
                    xywh: None,
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
            session.register_loaded_doc(doc_id, page);
        }

        // Prewarm doc_a via the registered SqliteBlobBatchReader with 0 HTTP, then project under 64 B.
        session.set_fetched_blob_budget(64);
        let sync_host = SqliteSyncHost::new(
            store.clone(),
            Arc::new(Mutex::new(affine_client::MemoryHostBridge::new(
                HostKind::Native,
                "test",
            ))),
            String::new(),
            tokio::runtime::Handle::current(),
        );
        session.set_local_blob_batch_reader(Arc::new(SqliteBlobBatchReader(sync_host.clone())));

        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut workspace = WorkspaceData::pending_local(Locale::default());
        workspace.scope.workspace_id = "ws-mobile-blobs".into();
        workspace.scope.account_id = "alice".into();
        workspace.scope.server_endpoint = "https://app.affine.pro".into();
        workspace.summary.is_cloud = true;
        assert!(bridge.is_for(&workspace));
        let mut cloud_sync = CloudBlobSync::new(
            Box::new(|| Box::new(NoopBlobPort)),
            SyncWake::default(),
            sync_host,
        );

        let plan_a = cloud_sync
            .prepare_visible_prewarm(&mut bridge, doc_a.id.as_str())
            .expect("first prewarm for doc_a should produce a disk plan");
        let outcome_a = plan_a.execute(&BlobPrewarmBudget::default());
        let prewarm_a = cloud_sync.commit_visible_prewarm(
            &mut bridge,
            &mut workspace,
            doc_a.id.as_str(),
            plan_a,
            outcome_a,
        );
        assert_eq!(prewarm_a.len(), 1);
        assert_eq!(prewarm_a[0].0, key_a);
        // Repeated timer ticks on unchanged (doc_id, doc_rev, fetched_rev) must skip SQLite reads.
        assert!(
            cloud_sync
                .prepare_visible_prewarm(&mut bridge, doc_a.id.as_str())
                .is_none()
        );
        cloud_sync.project(&mut bridge, &mut workspace, Some(doc_a.id.as_str()));
        assert!(workspace.local_blobs().contains_key(&key_a));
        assert_eq!(unique_mobile_blob_bytes(&bridge.session, &workspace), 64);

        // Switch to doc_b without manual pin overrides: commit_visible_prewarm pins doc_b first,
        // evicts key_a under 64 B, and synchronously prunes key_a from workspace.local_blobs.
        let plan_b = cloud_sync
            .prepare_visible_prewarm(&mut bridge, doc_b.id.as_str())
            .expect("prewarm for doc_b should produce a disk plan");
        let outcome_b = plan_b.execute(&BlobPrewarmBudget::default());
        let prewarm_b = cloud_sync.commit_visible_prewarm(
            &mut bridge,
            &mut workspace,
            doc_b.id.as_str(),
            plan_b,
            outcome_b,
        );
        assert_eq!(prewarm_b.len(), 1);
        assert_eq!(prewarm_b[0].0, key_b);
        assert!(bridge.session.displayable_blob(&key_a).is_none());
        assert!(cloud_sync.take_evicted());
        assert!(workspace.local_blobs().contains_key(&key_b));
        assert!(!workspace.local_blobs().contains_key(&key_a));
        assert_eq!(unique_mobile_blob_bytes(&bridge.session, &workspace), 64);

        cloud_sync.project(&mut bridge, &mut workspace, Some(doc_b.id.as_str()));
        assert_eq!(unique_mobile_blob_bytes(&bridge.session, &workspace), 64);

        // Background off-lock prewarm (`pin_as_visible = false`) must NOT unpin visible doc_b.
        let shared = Arc::new(Mutex::new(bridge));
        let bg_added = MobileWorkspaceBridge::prewarm_doc_off_lock(
            Some(&Arc::downgrade(&shared)),
            &mut workspace,
            doc_a.id.as_str(),
            false,
        );
        assert!(
            bg_added.is_empty(),
            "non-visible prewarm must not evict visible pinned doc_b under 64 B"
        );
        assert!(
            shared
                .lock()
                .unwrap()
                .session
                .displayable_blob(&key_b)
                .is_some()
        );

        // Visible switch back to doc_a via off-lock prewarm (`pin_as_visible = true`) pins doc_a,
        // loads key_a, and evicts key_b from both session and workspace.local_blobs.
        let recovered = MobileWorkspaceBridge::prewarm_doc_off_lock(
            Some(&Arc::downgrade(&shared)),
            &mut workspace,
            doc_a.id.as_str(),
            true,
        );
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].0, key_a);
        assert!(workspace.local_blobs().contains_key(&key_a));
        assert!(!workspace.local_blobs().contains_key(&key_b));
        assert_eq!(
            unique_mobile_blob_bytes(&shared.lock().unwrap().session, &workspace),
            64
        );
        let mut bridge = Arc::try_unwrap(shared).ok().unwrap().into_inner().unwrap();

        // Leaving the editor (`visible == None`) clears pinned docs and releases evicted Arcs.
        bridge.session.set_pinned_blob_docs(std::iter::empty());
        bridge.session.set_fetched_blob_budget(1);
        assert!(bridge.session.displayable_blob(&key_a).is_none());
        cloud_sync.project(&mut bridge, &mut workspace, None);
        assert!(cloud_sync.take_evicted());
        assert!(!workspace.local_blobs().contains_key(&key_a));
        assert_eq!(unique_mobile_blob_bytes(&bridge.session, &workspace), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_batch_does_not_read_under_bridge_lock() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct LockProbeBatchReader {
            outer_locked: Arc<AtomicBool>,
            observed_locked: Arc<Mutex<Vec<bool>>>,
        }
        impl LocalBlobBatchReader for LockProbeBatchReader {
            fn read_blobs_batch(
                &self,
                _keys: &[String],
                _budget: &BlobPrewarmBudget,
            ) -> LocalBlobBatchOutcome {
                self.observed_locked
                    .lock()
                    .unwrap()
                    .push(self.outer_locked.load(Ordering::SeqCst));
                LocalBlobBatchOutcome::default()
            }
        }

        let store = Arc::new(
            SqliteWorkspaceStore::open_in_memory("ws-mobile-lock")
                .await
                .unwrap(),
        );
        let mut session = store
            .load_workspace_session(
                "alice",
                1,
                HostKind::Native,
                "cloud",
                "https://app.affine.pro",
                0,
            )
            .await
            .unwrap();
        let bytes = vec![0x42u8; 64];
        let key = compute_blob_key(&bytes);
        store
            .storage()
            .set_blob(SetBlob {
                key: key.clone(),
                data: bytes,
                mime: "application/octet-stream".into(),
            })
            .await
            .unwrap();
        let (doc, _) = session
            .create_document("Doc", EditorDocMode::Page, None, 10)
            .unwrap();
        let mut page = PageDocSession::new(doc.id.as_str(), 10).unwrap();
        page.add_block(
            "page",
            BlockSpec::Page {
                title: "Doc".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "image",
            BlockSpec::Image {
                source_id: key,
                caption: String::new(),
                width: 1.0,
                height: 1.0,
                xywh: None,
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
        session.register_loaded_doc(doc.id.as_str(), page);

        let outer_locked = Arc::new(AtomicBool::new(false));
        let observed_locked = Arc::new(Mutex::new(Vec::new()));
        session.set_local_blob_batch_reader(Arc::new(LockProbeBatchReader {
            outer_locked: outer_locked.clone(),
            observed_locked: observed_locked.clone(),
        }));

        let sync_host = SqliteSyncHost::new(
            store,
            Arc::new(Mutex::new(affine_client::MemoryHostBridge::new(
                HostKind::Native,
                "test",
            ))),
            String::new(),
            tokio::runtime::Handle::current(),
        );
        let bridge = Arc::new(Mutex::new(MobileWorkspaceBridge::new(session)));
        let mut cloud_sync = CloudBlobSync::new(
            Box::new(|| Box::new(NoopBlobPort)),
            SyncWake::default(),
            sync_host,
        );

        let plan = {
            outer_locked.store(true, Ordering::SeqCst);
            let mut held = bridge.lock().unwrap();
            let plan = cloud_sync.prepare_visible_prewarm(&mut held, doc.id.as_str());
            outer_locked.store(false, Ordering::SeqCst);
            plan
        }
        .expect("missing blob should produce an off-lock prewarm plan");
        let _outcome = plan.execute(&BlobPrewarmBudget::default());

        {
            outer_locked.store(true, Ordering::SeqCst);
            let mut held = bridge.lock().unwrap();
            let _ = cloud_sync.poll(
                &mut held,
                BlobSyncAccess::ReadWrite,
                Some(doc.id.as_str()),
                1,
            );
            outer_locked.store(false, Ordering::SeqCst);
        }

        assert_eq!(*observed_locked.lock().unwrap(), vec![false]);
    }
}
