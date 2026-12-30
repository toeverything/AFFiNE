//! `WorkspaceSession` integration methods for Tier-3 background image prefetch.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use affine_store::{blob::matches_blob_sha256, workspace_db::FavoriteKind};

use super::blob_prefetch::{
    BlobPrefetchPolicy, NetworkMetering, PREFETCH_SINGLE_IMAGE_MAX_BYTES, PrefetchScope,
    PrefetchStoreOutcome,
};
use crate::{remote::RemoteError, session::WorkspaceSession};

impl WorkspaceSession {
    pub fn set_blob_prefetch_policy(&mut self, policy: BlobPrefetchPolicy) {
        if self.blob_prefetch.policy != policy {
            self.blob_prefetch.policy = policy;
            self.blob_prefetch.bump_epoch();
        }
    }

    pub fn blob_prefetch_policy(&self) -> BlobPrefetchPolicy {
        self.blob_prefetch.policy
    }

    pub fn set_network_metering(&mut self, metering: NetworkMetering) {
        if self.blob_prefetch.metering != metering {
            self.blob_prefetch.metering = metering;
            self.blob_prefetch.bump_epoch();
        }
    }

    pub fn network_metering(&self) -> NetworkMetering {
        self.blob_prefetch.metering
    }

    pub fn set_storage_quota_allows_prefetch(&mut self, allows: bool) {
        if self.blob_prefetch.quota_ok != allows {
            self.blob_prefetch.quota_ok = allows;
            self.blob_prefetch.bump_epoch();
        }
    }

    pub fn allows_blob_prefetch(&self) -> bool {
        self.blob_prefetch.allows_prefetch()
    }

    pub fn seed_local_blob_catalog(&mut self, entries: impl IntoIterator<Item = (String, u64)>) {
        self.blob_prefetch.catalog.seed(entries);
        self.blob_prefetch.bump_epoch();
    }

    pub fn replace_local_blob_catalog(&mut self, entries: impl IntoIterator<Item = (String, u64)>) {
        self.blob_prefetch.catalog.replace(entries);
        self.blob_prefetch.bump_epoch();
    }

    pub fn is_local_blob_catalog_seeded(&self) -> bool {
        self.blob_prefetch.catalog.is_seeded()
    }

    pub fn local_blob_catalog_bytes(&self) -> u64 {
        self.blob_prefetch.catalog.total_bytes()
    }

    pub fn local_blob_catalog_contains(&self, key: &str) -> bool {
        self.blob_prefetch.catalog.contains(key)
    }

    pub fn record_local_blob_present(&mut self, key: String, size: u64) {
        self.blob_prefetch.state.clear_tombstone(&key);
        self.blob_prefetch.catalog.record_present(key, size);
        self.blob_prefetch.bump_epoch();
    }

    pub fn record_local_blob_deleted(&mut self, key: &str) {
        self.blob_prefetch.catalog.record_deleted(key);
        self.blob_prefetch.state.suppress_tombstone(key);
        self.blob_prefetch.bump_epoch();
    }

    pub fn set_doc_image_blob_refs(&mut self, doc_id: &str, keys: Vec<String>) {
        self.blob_prefetch.refs.set_doc_refs(doc_id, keys);
        self.prune_orphaned_prefetch_entries();
        self.blob_prefetch.bump_epoch();
    }

    /// Seed image refs from an off-lock local scan only if no hot/cold commit indexed `doc_id`.
    pub fn seed_cold_doc_image_blob_refs_if_absent(
        &mut self,
        doc_id: &str,
        keys: Vec<String>,
    ) -> bool {
        let changed = self
            .blob_prefetch
            .refs
            .seed_cold_refs_if_absent(doc_id, keys);
        if changed {
            self.blob_prefetch.bump_epoch();
        }
        changed
    }

    pub fn mark_doc_local_missing_checked(&mut self, doc_id: &str) {
        self.blob_prefetch.refs.mark_local_missing_checked(doc_id);
    }

    pub fn remove_doc_image_blob_refs(&mut self, doc_id: &str) {
        self.blob_prefetch.refs.remove_doc(doc_id);
        self.prune_orphaned_prefetch_entries();
        self.blob_prefetch.bump_epoch();
    }

    pub fn doc_image_blob_refs(&self, doc_id: &str) -> &[String] {
        self.blob_prefetch.refs.get(doc_id)
    }

    pub(crate) fn stage_cold_doc_image_blob_refs(&mut self, doc_id: &str, keys: Vec<String>) {
        self.blob_prefetch.refs.stage_cold_refs(doc_id, keys);
    }

    pub(crate) fn commit_cold_doc_image_blob_refs(&mut self, doc_id: &str) {
        self.blob_prefetch.refs.commit_cold_refs(doc_id);
        self.blob_prefetch.bump_epoch();
    }

    pub(crate) fn discard_cold_doc_image_blob_refs(&mut self, doc_id: &str) {
        self.blob_prefetch.refs.discard_cold_refs(doc_id);
    }

    pub(crate) fn clear_pending_cold_doc_image_blob_refs(&mut self) {
        self.blob_prefetch.refs.clear_pending_cold();
    }

    /// Whether `doc_id` is currently live, non-trashed, not permanently deleted, and not revoked.
    pub(crate) fn is_doc_eligible_for_prefetch(&self, doc_id: &str) -> bool {
        if self.doc_sync.is_permanently_deleted(doc_id) || self.is_doc_permission_revoked(doc_id) {
            return false;
        }
        let directory = self.directory.lock_directory();
        directory
            .db()
            .root()
            .list_pages_shared()
            .ok()
            .is_some_and(|pages| pages.iter().any(|p| p.id == doc_id && !p.trashed))
    }

    /// Verify that `key` is still referenced by `source_doc` or another live eligible document.
    pub(crate) fn is_prefetch_key_still_valid(&self, key: &str, source_doc: Option<&str>) -> bool {
        if let Some(doc) = source_doc
            && self
                .blob_prefetch
                .refs
                .get(doc)
                .binary_search_by(|k| k.as_str().cmp(key))
                .is_ok()
            && self.is_doc_eligible_for_prefetch(doc)
        {
            return true;
        }
        let pages = {
            let directory = self.directory.lock_directory();
            directory
                .db()
                .root()
                .list_pages_shared()
                .unwrap_or_default()
        };
        let live: BTreeSet<&str> = pages
            .iter()
            .filter(|p| {
                !p.trashed
                    && !self.doc_sync.is_permanently_deleted(&p.id)
                    && !self.is_doc_permission_revoked(&p.id)
            })
            .map(|p| p.id.as_str())
            .collect();
        self.blob_prefetch
            .refs
            .has_any_referencing(key, |doc_id| live.contains(doc_id))
    }

    fn prune_orphaned_prefetch_entries(&mut self) {
        let pages = {
            let directory = self.directory.lock_directory();
            directory
                .db()
                .root()
                .list_pages_shared()
                .unwrap_or_default()
        };
        let live: BTreeSet<String> = pages
            .iter()
            .filter(|p| {
                !p.trashed
                    && !self.doc_sync.is_permanently_deleted(&p.id)
                    && !self.is_doc_permission_revoked(&p.id)
            })
            .map(|p| p.id.clone())
            .collect();
        let refs = &self.blob_prefetch.refs;
        self.blob_prefetch
            .staging
            .prune_unpersisted(|key| refs.has_any_referencing(key, |doc_id| live.contains(doc_id)));
        self.blob_prefetch
            .state
            .retain(|key| refs.has_any_referencing(key, |doc_id| live.contains(doc_id)));
    }

    /// Promote a staged prefetch payload into foreground `FetchedBlobs` (`from_server = false`)
    /// so opening a doc while its prefetched image is still flushing avoids a second HTTP fetch.
    pub(crate) fn promote_staged_prefetch_to_fetched(&mut self, key: &str) -> Option<Arc<Vec<u8>>> {
        let bytes = self.blob_prefetch.staging.get(key)?;
        if self.store_fetched_blob(key, bytes.as_ref().clone(), false) {
            return self.fetched_blobs.bytes.get(key).cloned();
        }
        None
    }

    /// Store a background-prefetched image payload strictly inside [`PrefetchStaging`],
    /// distinguishing permanent skips (empty or `> 16 MiB`) from transient staging-full pressure.
    pub(crate) fn store_prefetched_blob_outcome(
        &mut self,
        key: &str,
        bytes: Vec<u8>,
    ) -> PrefetchStoreOutcome {
        if bytes.is_empty() || bytes.len() > PREFETCH_SINGLE_IMAGE_MAX_BYTES {
            self.blob_prefetch.state.suppress_tombstone(key);
            self.blob_prefetch.bump_epoch();
            return PrefetchStoreOutcome::PermanentSkip;
        }
        if !matches_blob_sha256(key, &bytes) {
            return PrefetchStoreOutcome::StagingFull;
        }
        if self
            .blob_prefetch
            .staging
            .insert(key.to_owned(), Arc::new(bytes))
        {
            self.blob_prefetch.bump_epoch();
            PrefetchStoreOutcome::Staged
        } else {
            PrefetchStoreOutcome::StagingFull
        }
    }

    /// Store a background-prefetched image payload strictly inside [`PrefetchStaging`].
    pub fn store_prefetched_blob(&mut self, key: &str, bytes: Vec<u8>) -> bool {
        self.store_prefetched_blob_outcome(key, bytes) == PrefetchStoreOutcome::Staged
    }

    /// Return `true` when `key` is referenced by any currently open document (before or after
    /// `refresh_blob_refs`), so an in-flight Tier-3 download is promoted instead of cancelled.
    pub(crate) fn is_blob_needed_by_open_doc(&self, key: &str) -> bool {
        self.open_docs.keys().any(|doc_id| {
            self.fetched_blobs
                .refs
                .get(doc_id)
                .is_some_and(|(_, keys)| keys.contains(key))
                || self
                    .blob_prefetch
                    .refs
                    .get(doc_id)
                    .binary_search_by(|k| k.as_str().cmp(key))
                    .is_ok()
        })
    }

    pub fn prefetch_staging_bytes(&self) -> usize {
        self.blob_prefetch.staging.total_bytes()
    }

    pub fn prefetch_staging_count(&self) -> usize {
        self.blob_prefetch.staging.item_count()
    }

    pub fn begin_prefetch_blob_persists(&mut self) -> Vec<(String, Arc<Vec<u8>>)> {
        self.prune_orphaned_prefetch_entries();
        self.blob_prefetch.staging.begin_persists()
    }

    pub fn confirm_prefetch_blob_persists(&mut self, blobs: &[(String, Arc<Vec<u8>>)]) {
        self.blob_prefetch
            .staging
            .confirm_persists(blobs, &mut self.blob_prefetch.catalog);
        for (key, _) in blobs {
            self.blob_prefetch.state.clear(key);
        }
        if !blobs.is_empty() {
            self.blob_prefetch.bump_epoch();
        }
    }

    pub fn discard_prefetch_blob_persists(&mut self, blobs: &[(String, Arc<Vec<u8>>)]) {
        let now_ms = self.blob_prefetch.last_poll_ms;
        self.discard_prefetch_blob_persists_at(blobs, now_ms);
    }

    pub fn discard_prefetch_blob_persists_at(
        &mut self,
        blobs: &[(String, Arc<Vec<u8>>)],
        now_ms: i64,
    ) {
        self.blob_prefetch.staging.discard_persists(blobs);
        for (key, _) in blobs {
            self.blob_prefetch
                .state
                .record_failure(key, now_ms, &RemoteError::TransientNetwork);
        }
        if !blobs.is_empty() {
            self.blob_prefetch.bump_epoch();
        }
    }

    pub fn rollback_prefetch_blob_persists(&mut self, blobs: &[(String, Arc<Vec<u8>>)]) {
        let valid: BTreeSet<String> = blobs
            .iter()
            .filter(|(key, _)| self.is_prefetch_key_still_valid(key, None))
            .map(|(key, _)| key.clone())
            .collect();
        self.blob_prefetch
            .staging
            .rollback_persists_filtered(blobs, |key| valid.contains(key));
        self.blob_prefetch.bump_epoch();
    }

    pub(crate) fn record_prefetch_failure(&mut self, key: &str, now_ms: i64, error: &RemoteError) {
        self.blob_prefetch.state.record_failure(key, now_ms, error);
        self.blob_prefetch.bump_epoch();
    }

    /// Single-source deterministic priority ordering for background image prefetch.
    pub fn prioritized_prefetch_doc_ids(&self) -> Vec<String> {
        let favorites = self.favorites();
        let pages = {
            let directory = self.directory.lock_directory();
            directory
                .db()
                .root()
                .list_pages_shared()
                .unwrap_or_default()
        };
        let live_pages: BTreeMap<&str, _> = crate::collect_btree_map(
            pages
                .iter()
                .filter(|page| {
                    !page.trashed
                        && !self.doc_sync.is_permanently_deleted(&page.id)
                        && !self.is_doc_permission_revoked(&page.id)
                })
                .map(|page| (page.id.as_str(), page)),
        );
        let mut seen = BTreeSet::new();
        let mut ordered = Vec::new();
        for fav in &favorites {
            if fav.target.kind == FavoriteKind::Doc
                && live_pages.contains_key(fav.target.id.as_str())
                && seen.insert(fav.target.id.as_str())
            {
                ordered.push(fav.target.id.clone());
            }
        }
        let mut rest: Vec<_> = live_pages
            .values()
            .copied()
            .filter(|page| !seen.contains(page.id.as_str()))
            .collect();
        crate::sort_slice_by(&mut rest, |a, b| {
            let ts_a = a.updated_date_ms.unwrap_or(a.create_date_ms);
            let ts_b = b.updated_date_ms.unwrap_or(b.create_date_ms);
            Reverse(ts_a)
                .cmp(&Reverse(ts_b))
                .then_with(|| a.id.cmp(&b.id))
        });
        match self.blob_prefetch.policy.scope {
            PrefetchScope::AllDocs => ordered.extend(rest.into_iter().map(|p| p.id.clone())),
            PrefetchScope::FavoritesAndRecent { recent_limit } => {
                ordered.extend(rest.into_iter().take(recent_limit).map(|p| p.id.clone()));
            }
        }
        ordered
    }

    /// Return up to `max_docs` prioritized document IDs not yet checked by cold scan.
    /// Steady-state idle exits in O(1) with zero allocation once `(mutation_epoch, root_rev)` matches.
    pub fn unindexed_prefetch_doc_ids(&mut self, max_docs: usize) -> Vec<String> {
        if max_docs == 0 {
            return Vec::new();
        }
        let root_rev = self.directory.lock_directory().db().root().revision();
        let epoch = self.blob_prefetch.mutation_epoch;
        if self.blob_prefetch.cold_scan_idle == Some((epoch, root_rev)) {
            return Vec::new();
        }
        let ids: Vec<String> = self
            .prioritized_prefetch_doc_ids()
            .into_iter()
            .filter(|id| !self.blob_prefetch.refs.is_checked_for_cold_scan(id))
            .take(max_docs)
            .collect();
        if ids.is_empty() {
            self.blob_prefetch.cold_scan_idle = Some((epoch, root_rev));
        }
        ids
    }

    /// Whether Tier-3 background prefetch may currently run or remain active.
    pub(crate) fn can_dispatch_prefetch_tier(&self) -> bool {
        self.blob_prefetch.allows_prefetch()
            && self.blob_prefetch.catalog.is_seeded()
            && self.blob_prefetch.staging.can_accept_more()
            && self.blob_prefetch.has_disk_headroom()
            && !self.has_active_foreground_catalog_pull()
    }

    /// Select up to `limit` missing `(blob_key, doc_id)` image prefetch candidates in deterministic
    /// priority order, with O(1) zero-allocation early exit when steady-state idle.
    pub(crate) fn prefetch_candidates(
        &mut self,
        now_ms: i64,
        limit: usize,
    ) -> Vec<(String, String)> {
        self.blob_prefetch.last_poll_ms = now_ms;
        if limit == 0 || !self.can_dispatch_prefetch_tier() {
            return Vec::new();
        }
        let root_rev = self.directory.lock_directory().db().root().revision();
        let epoch = self.blob_prefetch.mutation_epoch;
        if let Some((cached_epoch, cached_root, next_due)) = self.blob_prefetch.idle_cache
            && cached_epoch == epoch
            && cached_root == root_rev
            && now_ms < next_due
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen_keys = BTreeSet::new();
        for doc_id in self.prioritized_prefetch_doc_ids() {
            let keys = self.blob_prefetch.refs.get(&doc_id);
            if keys.is_empty() {
                continue;
            }
            for key in keys {
                if !seen_keys.insert(key.as_str()) {
                    continue;
                }
                if self.blob_prefetch.catalog.contains(key)
                    || self.blobs.contains_key(key)
                    || self.fetched_blobs.bytes.contains_key(key)
                    || self.fetched_blobs.evicted_clean.contains(key)
                    || self.blob_prefetch.staging.contains_key(key)
                    || self.blob_prefetch.state.is_cooling_down(key, now_ms)
                {
                    continue;
                }
                out.push((key.clone(), doc_id.clone()));
                if out.len() >= limit {
                    return out;
                }
            }
        }
        if out.is_empty() {
            let next_due = self.blob_prefetch.state.next_due_ms(now_ms);
            self.blob_prefetch.idle_cache = Some((epoch, root_rev, next_due));
        }
        out
    }
}
