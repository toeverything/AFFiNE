//! Background low-priority image prefetch index, bounded staging, and disk budget catalog.
//!
//! Keeps prefetched image payloads strictly isolated from [`super::FetchedBlobs`] RAM so
//! background prefetching never evicts foreground images or bumps `fetched_blobs.revision`.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use blocksuite_playground_doc::{
    crdt_v1::{TRUSTED_INTEGRATION_MAX_STEPS, extract_image_blob_keys_from_updates_v1_with_budget},
    read::{BlockContent, PageSnapshot},
};

use crate::remote::RemoteError;

/// Soft local disk cache budget for Native Desktop (512 MiB).
pub const DESKTOP_PREFETCH_DISK_BUDGET_BYTES: u64 = 512 * 1024 * 1024;
/// Soft local disk cache budget for Web Desktop (128 MiB).
pub const WEB_PREFETCH_DISK_BUDGET_BYTES: u64 = 128 * 1024 * 1024;
/// Soft local disk cache budget for iOS and Android (128 MiB).
pub const MOBILE_PREFETCH_DISK_BUDGET_BYTES: u64 = 128 * 1024 * 1024;
/// Number of recent non-favorite documents included in Web and Mobile prefetch scope.
pub const MOBILE_WEB_RECENT_DOC_LIMIT: usize = 20;

/// Maximum total bytes held in [`PrefetchStaging`] before dispatching pauses (16 MiB).
pub const PREFETCH_STAGING_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of items held in [`PrefetchStaging`] before dispatching pauses.
pub const PREFETCH_STAGING_MAX_ITEMS: usize = 8;
/// Maximum single image size eligible for background prefetch (16 MiB).
pub const PREFETCH_SINGLE_IMAGE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Conservative reservation required in staging before dispatching another unknown-size image.
const PREFETCH_DISPATCH_RESERVE_BYTES: usize = 8 * 1024 * 1024;

pub(super) const PREFETCH_RETRY_BASE_MS: i64 = 2_000;
pub(super) const PREFETCH_RETRY_MAX_MS: i64 = 300_000;

static NEXT_SESSION_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// Host-reported network metering state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NetworkMetering {
    #[default]
    Unknown,
    Unmetered,
    Metered,
}

/// Which non-trashed workspace documents are eligible for background image prefetch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrefetchScope {
    AllDocs,
    FavoritesAndRecent { recent_limit: usize },
}

/// Per-platform background image prefetch policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobPrefetchPolicy {
    pub enabled: bool,
    pub scope: PrefetchScope,
    pub soft_disk_budget_bytes: u64,
    /// When `true`, `NetworkMetering::Unknown` pauses prefetch (fail-closed on iOS/Android).
    /// When `false`, `NetworkMetering::Unknown` allows prefetch (Safari 17+ / Desktop Native).
    pub require_unmetered: bool,
}

impl Default for BlobPrefetchPolicy {
    fn default() -> Self {
        Self::disabled()
    }
}

impl BlobPrefetchPolicy {
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            scope: PrefetchScope::FavoritesAndRecent {
                recent_limit: MOBILE_WEB_RECENT_DOC_LIMIT,
            },
            soft_disk_budget_bytes: 0,
            require_unmetered: true,
        }
    }

    pub const fn desktop_native() -> Self {
        Self {
            enabled: true,
            scope: PrefetchScope::AllDocs,
            soft_disk_budget_bytes: DESKTOP_PREFETCH_DISK_BUDGET_BYTES,
            require_unmetered: false,
        }
    }

    pub const fn web_desktop() -> Self {
        Self {
            enabled: true,
            scope: PrefetchScope::FavoritesAndRecent {
                recent_limit: MOBILE_WEB_RECENT_DOC_LIMIT,
            },
            soft_disk_budget_bytes: WEB_PREFETCH_DISK_BUDGET_BYTES,
            require_unmetered: false,
        }
    }

    pub const fn mobile() -> Self {
        Self {
            enabled: true,
            scope: PrefetchScope::FavoritesAndRecent {
                recent_limit: MOBILE_WEB_RECENT_DOC_LIMIT,
            },
            soft_disk_budget_bytes: MOBILE_PREFETCH_DISK_BUDGET_BYTES,
            require_unmetered: true,
        }
    }

    pub const fn allows_prefetch(self, metering: NetworkMetering, quota_ok: bool) -> bool {
        if !self.enabled || !quota_ok || self.soft_disk_budget_bytes == 0 {
            return false;
        }
        if self.require_unmetered {
            matches!(metering, NetworkMetering::Unmetered)
        } else {
            !matches!(metering, NetworkMetering::Metered)
        }
    }
}

/// Compact per-document index of `affine:image` blob keys (zero entries for image-less docs).
#[derive(Clone, Debug, Default)]
pub struct DocBlobRefIndex {
    docs: BTreeMap<String, Vec<String>>,
    pending_cold: BTreeMap<String, Vec<String>>,
    scanned_docs: BTreeSet<String>,
    /// Documents absent from local storage during a cold scan; avoids rescanning without
    /// blocking later cold/hot commits.
    local_missing_checked: BTreeSet<String>,
}

impl DocBlobRefIndex {
    pub fn set_doc_refs(&mut self, doc_id: &str, mut keys: Vec<String>) {
        keys.retain(|k| !k.trim().is_empty());
        crate::sort_slice(&mut keys);
        keys.dedup();
        self.scanned_docs.insert(doc_id.to_owned());
        self.local_missing_checked.remove(doc_id);
        if keys.is_empty() {
            self.docs.remove(doc_id);
        } else {
            self.docs.insert(doc_id.to_owned(), keys);
        }
    }

    /// Seed refs from an off-lock cold scan ONLY if no hot/cold commit already indexed `doc_id`.
    pub fn seed_cold_refs_if_absent(&mut self, doc_id: &str, keys: Vec<String>) -> bool {
        if self.scanned_docs.contains(doc_id) || self.docs.contains_key(doc_id) {
            return false;
        }
        self.set_doc_refs(doc_id, keys);
        true
    }

    pub fn mark_local_missing_checked(&mut self, doc_id: &str) {
        if !self.scanned_docs.contains(doc_id) && !self.docs.contains_key(doc_id) {
            self.local_missing_checked.insert(doc_id.to_owned());
        }
    }

    pub fn stage_cold_refs(&mut self, doc_id: &str, mut keys: Vec<String>) {
        keys.retain(|k| !k.trim().is_empty());
        crate::sort_slice(&mut keys);
        keys.dedup();
        self.pending_cold.insert(doc_id.to_owned(), keys);
    }

    pub fn commit_cold_refs(&mut self, doc_id: &str) {
        if let Some(keys) = self.pending_cold.remove(doc_id) {
            self.set_doc_refs(doc_id, keys);
        }
    }

    pub fn discard_cold_refs(&mut self, doc_id: &str) {
        self.pending_cold.remove(doc_id);
    }

    pub fn clear_pending_cold(&mut self) {
        self.pending_cold.clear();
    }

    pub fn remove_doc(&mut self, doc_id: &str) {
        self.docs.remove(doc_id);
        self.pending_cold.remove(doc_id);
        self.scanned_docs.remove(doc_id);
        self.local_missing_checked.remove(doc_id);
    }

    pub fn get(&self, doc_id: &str) -> &[String] {
        self.docs.get(doc_id).map_or(&[], Vec::as_slice)
    }

    pub fn is_checked_for_cold_scan(&self, doc_id: &str) -> bool {
        self.scanned_docs.contains(doc_id) || self.local_missing_checked.contains(doc_id)
    }

    pub fn has_any_referencing(&self, key: &str, mut pred: impl FnMut(&str) -> bool) -> bool {
        self.docs.iter().any(|(doc_id, keys)| {
            keys.binary_search_by(|k| k.as_str().cmp(key)).is_ok() && pred(doc_id)
        })
    }

    pub fn len(&self) -> usize {
        self.docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }
}

/// Outcome of attempting to stage a downloaded Tier-3 image payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrefetchStoreOutcome {
    Staged,
    PermanentSkip,
    StagingFull,
}

/// Independent bounded staging buffer for prefetched images awaiting durable persistence.
///
/// Entries live outside [`super::FetchedBlobs`] and drop immediately after persist confirmation.
#[derive(Clone, Debug, Default)]
pub struct PrefetchStaging {
    unpersisted: BTreeMap<String, Arc<Vec<u8>>>,
    in_flight_persists: BTreeMap<String, (usize, Arc<Vec<u8>>)>,
    total_bytes: usize,
}

impl PrefetchStaging {
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn item_count(&self) -> usize {
        self.unpersisted
            .len()
            .saturating_add(self.in_flight_persists.len())
    }

    pub fn has_pending(&self) -> bool {
        !self.unpersisted.is_empty() || !self.in_flight_persists.is_empty()
    }

    /// True when staging has room for another unknown-size image (reserving 8 MiB headroom).
    pub fn can_accept_more(&self) -> bool {
        self.total_bytes
            .saturating_add(PREFETCH_DISPATCH_RESERVE_BYTES)
            <= PREFETCH_STAGING_MAX_BYTES
            && self.item_count() < PREFETCH_STAGING_MAX_ITEMS
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.unpersisted.contains_key(key) || self.in_flight_persists.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        self.unpersisted
            .get(key)
            .cloned()
            .or_else(|| self.in_flight_persists.get(key).map(|(_, b)| b.clone()))
    }

    /// Insert `bytes` into `unpersisted`, strictly enforcing the `16 MiB` and `8` item ceilings
    /// across `unpersisted + in_flight_persists` before mutating state.
    pub fn insert(&mut self, key: String, bytes: Arc<Vec<u8>>) -> bool {
        let len = bytes.len();
        if len == 0 || len > PREFETCH_SINGLE_IMAGE_MAX_BYTES {
            return false;
        }
        if self.in_flight_persists.contains_key(&key) {
            return true;
        }
        let existing_unpersisted_len = self.unpersisted.get(&key).map(|b| b.len());
        let projected_bytes = if let Some(old) = existing_unpersisted_len {
            self.total_bytes.saturating_sub(old).saturating_add(len)
        } else {
            self.total_bytes.saturating_add(len)
        };
        let projected_items = if existing_unpersisted_len.is_some() {
            self.item_count()
        } else {
            self.item_count().saturating_add(1)
        };
        if projected_bytes > PREFETCH_STAGING_MAX_BYTES
            || projected_items > PREFETCH_STAGING_MAX_ITEMS
        {
            return false;
        }
        self.unpersisted.insert(key, bytes);
        self.total_bytes = projected_bytes;
        true
    }

    pub fn prune_unpersisted(&mut self, mut keep: impl FnMut(&str) -> bool) {
        let dropped: Vec<String> = self
            .unpersisted
            .keys()
            .filter(|key| !keep(key))
            .cloned()
            .collect();
        for key in dropped {
            if let Some(removed) = self.unpersisted.remove(&key)
                && !self.in_flight_persists.contains_key(&key)
            {
                self.total_bytes = self.total_bytes.saturating_sub(removed.len());
            }
        }
    }

    pub fn begin_persists(&mut self) -> Vec<(String, Arc<Vec<u8>>)> {
        let taken: Vec<(String, Arc<Vec<u8>>)> =
            std::mem::take(&mut self.unpersisted).into_iter().collect();
        for (key, bytes) in &taken {
            if let Some((count, _)) = self.in_flight_persists.get_mut(key) {
                *count = count.saturating_add(1);
            } else {
                self.in_flight_persists
                    .insert(key.clone(), (1, bytes.clone()));
            }
        }
        taken
    }

    pub fn confirm_persists(
        &mut self,
        blobs: &[(String, Arc<Vec<u8>>)],
        catalog: &mut LocalBlobCatalog,
    ) {
        for (key, bytes) in blobs {
            let mut drop_entry = false;
            if let Some((count, stored)) = self.in_flight_persists.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    if !self.unpersisted.contains_key(key) {
                        self.total_bytes = self.total_bytes.saturating_sub(stored.len());
                    }
                    drop_entry = true;
                }
            }
            if drop_entry {
                self.in_flight_persists.remove(key);
            }
            catalog.record_present(key.clone(), bytes.len() as u64);
        }
    }

    pub fn rollback_persists_filtered(
        &mut self,
        blobs: &[(String, Arc<Vec<u8>>)],
        mut keep: impl FnMut(&str) -> bool,
    ) {
        for (key, bytes) in blobs {
            let mut drop_entry = false;
            if let Some((count, stored)) = self.in_flight_persists.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    if !self.unpersisted.contains_key(key) {
                        self.total_bytes = self.total_bytes.saturating_sub(stored.len());
                    }
                    drop_entry = true;
                }
            }
            if drop_entry {
                self.in_flight_persists.remove(key);
            }
            if keep(key) {
                self.insert(key.clone(), bytes.clone());
            }
        }
    }

    /// Release `in_flight_persists` entries without re-inserting into `unpersisted` or recording
    /// them in `LocalBlobCatalog` (used for skipped tombstones or best-effort quota rejection).
    pub fn discard_persists(&mut self, blobs: &[(String, Arc<Vec<u8>>)]) {
        for (key, _) in blobs {
            let mut drop_entry = false;
            if let Some((count, stored)) = self.in_flight_persists.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    if !self.unpersisted.contains_key(key) {
                        self.total_bytes = self.total_bytes.saturating_sub(stored.len());
                    }
                    drop_entry = true;
                }
            }
            if drop_entry {
                self.in_flight_persists.remove(key);
            }
        }
    }
}

/// Single-seed in-memory catalog of locally persisted blobs (`u64` byte accounting for `wasm32`).
#[derive(Clone, Debug, Default)]
pub struct LocalBlobCatalog {
    sizes: BTreeMap<String, u64>,
    total_bytes: u64,
    seeded: bool,
}

impl LocalBlobCatalog {
    pub fn seed(&mut self, entries: impl IntoIterator<Item = (String, u64)>) {
        for (key, size) in entries {
            self.record_present(key, size);
        }
        self.seeded = true;
    }

    pub fn replace(&mut self, entries: impl IntoIterator<Item = (String, u64)>) {
        self.sizes.clear();
        self.total_bytes = 0;
        for (key, size) in entries {
            self.record_present(key, size);
        }
        self.seeded = true;
    }

    pub fn is_seeded(&self) -> bool {
        self.seeded
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn len(&self) -> usize {
        self.sizes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sizes.is_empty()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.sizes.contains_key(key)
    }

    pub fn record_present(&mut self, key: String, size: u64) {
        if let Some(old) = self.sizes.insert(key, size) {
            self.total_bytes = self.total_bytes.saturating_sub(old);
        }
        self.total_bytes = self.total_bytes.saturating_add(size);
    }

    pub fn record_deleted(&mut self, key: &str) {
        if let Some(old) = self.sizes.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(old);
        }
    }
}

/// Isolated retry/cooldown state for Tier-3 prefetch failures and mount-scoped tombstones.
#[derive(Clone, Debug, Default)]
pub struct BlobPrefetchState {
    retry: BTreeMap<String, (u32, i64)>,
    suppressed_tombstones: BTreeSet<String>,
}

impl BlobPrefetchState {
    pub fn is_cooling_down(&self, key: &str, now_ms: i64) -> bool {
        self.suppressed_tombstones.contains(key)
            || self.retry.get(key).is_some_and(|(_, at)| now_ms < *at)
    }

    pub fn suppress_tombstone(&mut self, key: &str) {
        self.suppressed_tombstones.insert(key.to_owned());
    }

    pub fn clear_tombstone(&mut self, key: &str) {
        self.suppressed_tombstones.remove(key);
    }

    pub fn next_due_ms(&self, now_ms: i64) -> i64 {
        self.retry
            .values()
            .filter_map(|&(_, at)| (at > now_ms).then_some(at))
            .min()
            .unwrap_or(i64::MAX)
    }

    pub fn record_failure(&mut self, key: &str, now_ms: i64, error: &RemoteError) {
        let attempts = self.retry.get(key).map_or(0, |(n, _)| *n).min(16);
        let delay = match error {
            RemoteError::RateLimited {
                retry_after_ms: Some(ms),
            } => i64::try_from(*ms).unwrap_or(i64::MAX),
            _ => PREFETCH_RETRY_BASE_MS
                .saturating_mul(1_i64 << attempts)
                .min(PREFETCH_RETRY_MAX_MS),
        };
        let at = now_ms.saturating_add(delay);
        let entry = self.retry.entry(key.to_owned()).or_insert((0, at));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = at;
    }

    pub fn clear(&mut self, key: &str) {
        self.retry.remove(key);
        self.suppressed_tombstones.remove(key);
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.retry.retain(|k, _| keep(k));
    }
}

/// Aggregate background image prefetch runtime stored on [`WorkspaceSession`].
#[derive(Clone, Debug)]
pub(crate) struct BlobPrefetchRuntime {
    pub(crate) instance_id: u64,
    pub(crate) policy: BlobPrefetchPolicy,
    pub(crate) metering: NetworkMetering,
    pub(crate) quota_ok: bool,
    pub(crate) refs: DocBlobRefIndex,
    pub(crate) staging: PrefetchStaging,
    pub(crate) catalog: LocalBlobCatalog,
    pub(crate) state: BlobPrefetchState,
    pub(super) mutation_epoch: u64,
    /// `(mutation_epoch, root_revision, next_retry_due_ms)` for O(1) zero-alloc steady-state idle.
    pub(super) idle_cache: Option<(u64, u64, i64)>,
    /// `(mutation_epoch, root_revision)` when all cold docs have been scanned/checked.
    pub(super) cold_scan_idle: Option<(u64, u64)>,
    pub(super) last_poll_ms: i64,
}

impl Default for BlobPrefetchRuntime {
    fn default() -> Self {
        Self {
            instance_id: NEXT_SESSION_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            policy: BlobPrefetchPolicy::disabled(),
            metering: NetworkMetering::Unknown,
            quota_ok: true,
            refs: DocBlobRefIndex::default(),
            staging: PrefetchStaging::default(),
            catalog: LocalBlobCatalog::default(),
            state: BlobPrefetchState::default(),
            mutation_epoch: 0,
            idle_cache: None,
            cold_scan_idle: None,
            last_poll_ms: 0,
        }
    }
}

impl BlobPrefetchRuntime {
    pub(crate) fn bump_epoch(&mut self) {
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        self.idle_cache = None;
        self.cold_scan_idle = None;
    }

    pub(crate) fn allows_prefetch(&self) -> bool {
        self.policy.allows_prefetch(self.metering, self.quota_ok)
    }

    pub(crate) fn has_disk_headroom(&self) -> bool {
        let used = self
            .catalog
            .total_bytes()
            .saturating_add(self.staging.total_bytes() as u64);
        used < self.policy.soft_disk_budget_bytes
    }
}

/// Extract sorted, deduplicated `affine:image` blob keys from one or more persisted CRDT V1
/// frames without re-encoding a merged buffer. Returns `None` on malformed or incomplete frames.
pub fn extract_image_blob_keys_from_updates_v1<'a, I>(updates: I) -> Option<Vec<String>>
where
    I: IntoIterator<Item = &'a [u8]>,
{
    extract_image_blob_keys_from_updates_v1_with_budget(updates, TRUSTED_INTEGRATION_MAX_STEPS).ok()
}

/// Extract sorted, deduplicated `affine:image` `source_id` keys from a [`PageSnapshot`].
pub fn snapshot_image_blob_keys(snapshot: &PageSnapshot) -> Vec<String> {
    let mut keys: Vec<String> = snapshot
        .root
        .iter()
        .chain(&snapshot.detached)
        .flat_map(|node| node.walk())
        .filter_map(|block| match &block.content {
            BlockContent::Image { source_id, .. } => {
                let trimmed = source_id.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            _ => None,
        })
        .collect();
    crate::sort_slice(&mut keys);
    keys.dedup();
    keys
}
