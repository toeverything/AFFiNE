//! Internal transfer pool and retry scheduling helpers for [`super::BlobSyncQueue`].

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::Arc,
};

use affine_store::{AccountScope, DocAddress, blob::matches_blob_sha256};

use super::blob_queue::{BlobPassReport, BlobSyncLimits, BlobSyncQueue, LocalBlobReader};
use crate::{
    ClientError,
    blob_ingest::BlobUploadState,
    remote::{AuthorizedBlobSource, BlobPort, BlobReceipt, RemoteError},
    session::WorkspaceSession,
};

const RETRY_BASE_MS: i64 = 500;
const RETRY_MAX_MS: i64 = 30_000;
const BLOB_DOWNLOAD_MISSES_SHOWN_FAILED: u32 = 3;
/// Conservative byte reservation for downloads whose size is not yet known (`MAX_IN_FLIGHT_BLOB_BYTES / 2` = 8 MiB, capping unknown-size downloads to at most 2 concurrent transfers).
pub(super) const DEFAULT_UNKNOWN_DOWNLOAD_BYTES: usize =
    super::blob_queue::MAX_IN_FLIGHT_BLOB_BYTES / 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DownloadTier {
    Foreground,
    Background,
    Prefetch,
}

pub(super) enum BlobWork {
    Upload {
        key: String,
        mime: String,
        bytes: Arc<Vec<u8>>,
    },
    Download {
        key: String,
        address: DocAddress,
        document: String,
        tier: DownloadTier,
        read_local: bool,
        estimated_bytes: usize,
    },
}

impl BlobWork {
    pub(super) fn key(&self) -> &str {
        match self {
            Self::Upload { key, .. } | Self::Download { key, .. } => key,
        }
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        match self {
            Self::Upload { bytes, .. } => bytes.len(),
            Self::Download {
                estimated_bytes, ..
            } => *estimated_bytes,
        }
    }
}

pub(super) enum Fetched {
    Stored(Vec<u8>),
    Server(Vec<u8>),
}

pub(super) enum TransferResult {
    Upload(Result<BlobReceipt, RemoteError>),
    Download(Result<Fetched, RemoteError>),
}

pub(super) type Ports = (Box<dyn BlobPort>, Box<dyn LocalBlobReader>);
pub(super) type Request = Pin<Box<dyn Future<Output = (Ports, TransferResult)>>>;

pub(super) struct TransferMeta {
    pub(super) key: String,
    pub(super) document: Option<String>,
    pub(super) address: Option<DocAddress>,
    pub(super) read_local: bool,
    pub(super) tier: Option<DownloadTier>,
    pub(super) estimated_bytes: usize,
}

pub(super) struct Transfer {
    pub(super) meta: TransferMeta,
    pub(super) request: Request,
}

#[derive(Clone, Copy)]
pub(super) enum BlobDocuments<'a> {
    Open {
        foreground: Option<&'a str>,
    },
    Visible {
        doc: Option<&'a str>,
        cache_ready: bool,
    },
}

impl BlobDocuments<'_> {
    pub(super) fn allows(self, document: &str) -> bool {
        match self {
            Self::Open { .. } => true,
            Self::Visible { doc, .. } => doc == Some(document),
        }
    }

    pub(super) fn is_foreground(self, document: &str) -> bool {
        match self {
            Self::Open { foreground } => foreground == Some(document),
            Self::Visible { doc, .. } => doc == Some(document),
        }
    }
}

pub(super) struct RunningPass {
    pub(super) scope: AccountScope,
    pub(super) workspace_id: String,
    pub(super) session_instance_id: u64,
    pub(super) uploads: VecDeque<BlobWork>,
    pub(super) foreground_downloads: VecDeque<BlobWork>,
    pub(super) background_downloads: VecDeque<BlobWork>,
    pub(super) prefetch_downloads: VecDeque<BlobWork>,
    pub(super) active: Vec<Transfer>,
    pub(super) in_flight_keys: BTreeSet<String>,
    pub(super) in_flight_bytes: usize,
    pub(super) idle_ports: Vec<Ports>,
}

pub(super) type CacheRead = Pin<Box<dyn Future<Output = Vec<(String, Vec<u8>)>>>>;

pub(super) struct VisibleCache {
    pub(super) scope: AccountScope,
    pub(super) workspace: String,
    pub(super) document: String,
    pub(super) checked: BTreeSet<String>,
    pub(super) read: Option<CacheRead>,
}

impl RunningPass {
    pub(super) fn belongs_to(&self, session: &WorkspaceSession) -> bool {
        session.sync_scope.as_ref() == Some(&self.scope)
            && session.space_id == self.workspace_id
            && session.blob_prefetch.instance_id == self.session_instance_id
    }

    pub(super) fn has_queued(&self) -> bool {
        !self.uploads.is_empty()
            || !self.foreground_downloads.is_empty()
            || !self.background_downloads.is_empty()
            || !self.prefetch_downloads.is_empty()
    }

    pub(super) fn contains_key(&self, key: &str) -> bool {
        self.in_flight_keys.contains(key)
            || self.uploads.iter().any(|w| w.key() == key)
            || self.foreground_downloads.iter().any(|w| w.key() == key)
            || self.background_downloads.iter().any(|w| w.key() == key)
            || self.prefetch_downloads.iter().any(|w| w.key() == key)
    }

    /// Re-bucket queued downloads when the active foreground document changes.
    pub(super) fn reclassify_downloads(&mut self, docs: BlobDocuments<'_>) {
        let mut next_fg = VecDeque::new();
        let mut next_bg = VecDeque::new();
        for mut item in self
            .foreground_downloads
            .drain(..)
            .chain(self.background_downloads.drain(..))
        {
            if let BlobWork::Download {
                ref document,
                ref mut tier,
                ..
            } = item
            {
                if docs.is_foreground(document) {
                    *tier = DownloadTier::Foreground;
                    next_fg.push_back(item);
                } else {
                    *tier = DownloadTier::Background;
                    next_bg.push_back(item);
                }
            }
        }
        self.foreground_downloads = next_fg;
        self.background_downloads = next_bg;
        for transfer in &mut self.active {
            if let (Some(doc), Some(tier)) = (
                transfer.meta.document.as_deref(),
                transfer.meta.tier.as_mut(),
            ) && *tier != DownloadTier::Prefetch
            {
                *tier = if docs.is_foreground(doc) {
                    DownloadTier::Foreground
                } else {
                    DownloadTier::Background
                };
            }
        }
    }

    /// Promote an in-flight or queued background/prefetch download to foreground priority if the
    /// foreground doc now needs it.
    pub(super) fn promote_background_to_foreground(
        &mut self,
        key: &str,
        address: DocAddress,
        document: String,
    ) -> bool {
        if let Some(active) = self
            .active
            .iter_mut()
            .find(|t| t.meta.key == key && t.meta.document.is_some())
        {
            active.meta.address = Some(address);
            active.meta.document = Some(document);
            active.meta.tier = Some(DownloadTier::Foreground);
            return true;
        }
        for queue in [&mut self.background_downloads, &mut self.prefetch_downloads] {
            if let Some(pos) = queue.iter().position(|w| w.key() == key)
                && let Some(mut item) = queue.remove(pos)
                && let BlobWork::Download {
                    address: ref mut addr,
                    document: ref mut doc,
                    ref mut tier,
                    ..
                } = item
            {
                *addr = address;
                *doc = document;
                *tier = DownloadTier::Foreground;
                self.foreground_downloads.push_front(item);
                return true;
            }
        }
        false
    }

    pub(super) fn cancel_active_uploads(&mut self, session: &mut WorkspaceSession) {
        let mut idx = 0;
        while idx < self.active.len() {
            if self.active[idx].meta.document.is_none() {
                let removed = self.active.swap_remove(idx);
                self.in_flight_keys.remove(&removed.meta.key);
                self.in_flight_bytes = self
                    .in_flight_bytes
                    .saturating_sub(removed.meta.estimated_bytes);
                set_state(session, &removed.meta.key, BlobUploadState::Queued);
            } else {
                idx += 1;
            }
        }
        self.uploads.clear();
    }

    pub(super) fn cancel_disallowed_downloads(
        &mut self,
        session: &WorkspaceSession,
        docs: BlobDocuments<'_>,
        allow_prefetch: bool,
    ) {
        let mut idx = 0;
        while idx < self.active.len() {
            let disallowed = match self.active[idx].meta.tier {
                Some(DownloadTier::Prefetch) => {
                    !session.is_blob_needed_by_open_doc(&self.active[idx].meta.key)
                        && (!allow_prefetch
                            || !session.is_prefetch_key_still_valid(
                                &self.active[idx].meta.key,
                                self.active[idx].meta.document.as_deref(),
                            ))
                }
                Some(DownloadTier::Foreground | DownloadTier::Background) => self.active[idx]
                    .meta
                    .document
                    .as_deref()
                    .is_some_and(|doc| !docs.allows(doc)),
                None => false,
            };
            if disallowed {
                let removed = self.active.swap_remove(idx);
                self.in_flight_keys.remove(&removed.meta.key);
                self.in_flight_bytes = self
                    .in_flight_bytes
                    .saturating_sub(removed.meta.estimated_bytes);
            } else {
                idx += 1;
            }
        }
        let retain_doc = |item: &BlobWork| match item {
            BlobWork::Upload { .. } => true,
            BlobWork::Download { document, .. } => docs.allows(document),
        };
        self.foreground_downloads.retain(retain_doc);
        self.background_downloads.retain(retain_doc);
        if !allow_prefetch {
            self.prefetch_downloads.clear();
        } else {
            self.prefetch_downloads.retain(|item| match item {
                BlobWork::Download { key, document, .. } => {
                    session.is_prefetch_key_still_valid(key, Some(document.as_str()))
                }
                BlobWork::Upload { .. } => true,
            });
        }
    }

    /// Cancel all active Tier-3 prefetch transfers so an exclusive oversized upload or a waiting
    /// Tier-2 open-doc download can run immediately.
    fn cancel_active_prefetch(&mut self) -> bool {
        let mut cancelled = false;
        let mut idx = 0;
        while idx < self.active.len() {
            if self.active[idx].meta.tier == Some(DownloadTier::Prefetch) {
                let removed = self.active.swap_remove(idx);
                self.in_flight_keys.remove(&removed.meta.key);
                self.in_flight_bytes = self
                    .in_flight_bytes
                    .saturating_sub(removed.meta.estimated_bytes);
                if let (Some(document), Some(address)) =
                    (removed.meta.document, removed.meta.address)
                {
                    self.prefetch_downloads.push_front(BlobWork::Download {
                        key: removed.meta.key,
                        address,
                        document,
                        tier: DownloadTier::Prefetch,
                        read_local: removed.meta.read_local,
                        estimated_bytes: removed.meta.estimated_bytes,
                    });
                }
                cancelled = true;
            } else {
                idx += 1;
            }
        }
        cancelled
    }

    /// Preempt the fewest active background downloads needed so a queued priority item of
    /// `item_bytes` can dispatch alongside `pending_slots` already-planned priority items
    /// (`reserved_bytes`) within both `max_concurrent` and `max_in_flight_bytes`.
    ///
    /// Returns `true` if the item fits (with zero or minimal preemption), or `false` without
    /// canceling anything if the item cannot fit even after preempting all background downloads
    /// (or if `item_bytes >= limits.max_in_flight_bytes`, letting active slots drain naturally).
    fn preempt_background_for(
        &mut self,
        item_bytes: usize,
        reserved_bytes: usize,
        pending_slots: usize,
        limits: BlobSyncLimits,
    ) -> bool {
        let max_slots = limits.max_concurrent.max(1);
        let needed_bytes = reserved_bytes.saturating_add(item_bytes);
        let fits = |active_len: usize, in_flight: usize| {
            active_len + pending_slots < max_slots
                && ((active_len == 0 && pending_slots == 0)
                    || in_flight.saturating_add(needed_bytes) <= limits.max_in_flight_bytes)
        };
        if fits(self.active.len(), self.in_flight_bytes) {
            return true;
        }
        // Single items at or above the byte budget need an empty pool: immediately preempt
        // Tier-3 prefetch when only Tier-3 is active; otherwise let Tier-1/Tier-2 drain naturally.
        if item_bytes >= limits.max_in_flight_bytes {
            if pending_slots == 0
                && !self.active.is_empty()
                && self
                    .active
                    .iter()
                    .all(|t| t.meta.tier == Some(DownloadTier::Prefetch))
            {
                return self.cancel_active_prefetch();
            }
            return false;
        }
        let mut bg: Vec<(usize, bool, usize)> = self
            .active
            .iter()
            .enumerate()
            .filter_map(|(idx, t)| match t.meta.tier {
                Some(DownloadTier::Prefetch) => Some((idx, true, t.meta.estimated_bytes)),
                Some(DownloadTier::Background) => Some((idx, false, t.meta.estimated_bytes)),
                _ => None,
            })
            .collect();
        // Always preempt Tier-3 prefetch before touching Tier-2 open-doc background downloads.
        crate::sort_slice_by(&mut bg, |a, b| {
            (!a.1, std::cmp::Reverse(a.2)).cmp(&(!b.1, std::cmp::Reverse(b.2)))
        });
        let mut chosen = Vec::new();
        let mut rem_len = self.active.len();
        let mut rem_bytes = self.in_flight_bytes;
        for (idx, _, bytes) in bg {
            chosen.push(idx);
            rem_len -= 1;
            rem_bytes = rem_bytes.saturating_sub(bytes);
            if fits(rem_len, rem_bytes) {
                crate::sort_slice_by(&mut chosen, |a, b| b.cmp(a));
                for pos in chosen {
                    let removed = self.active.swap_remove(pos);
                    self.in_flight_keys.remove(&removed.meta.key);
                    self.in_flight_bytes = self
                        .in_flight_bytes
                        .saturating_sub(removed.meta.estimated_bytes);
                    if let (Some(document), Some(address), Some(tier)) = (
                        removed.meta.document,
                        removed.meta.address,
                        removed.meta.tier,
                    ) {
                        let work = BlobWork::Download {
                            key: removed.meta.key,
                            address,
                            document,
                            tier,
                            read_local: removed.meta.read_local,
                            estimated_bytes: removed.meta.estimated_bytes,
                        };
                        if tier == DownloadTier::Prefetch {
                            self.prefetch_downloads.push_front(work);
                        } else {
                            self.background_downloads.push_front(work);
                        }
                    }
                }
                return true;
            }
        }
        false
    }

    fn pop_next_fitting(
        &mut self,
        limits: BlobSyncLimits,
        allow_prefetch: bool,
    ) -> Option<BlobWork> {
        let active_uploads = self
            .active
            .iter()
            .filter(|t| t.meta.document.is_none())
            .count();
        let has_waiting_priority = self
            .uploads
            .iter()
            .chain(self.foreground_downloads.iter())
            .any(|item| !self.in_flight_keys.contains(item.key()));

        // Reserve at least 1 slot for uploads when backlogged and 1 slot for foreground downloads.
        let order: [u8; 3] = if !self.uploads.is_empty() && active_uploads == 0 {
            [0, 1, 2]
        } else {
            [1, 0, 2]
        };

        for bucket in order {
            // When priority uploads or foreground downloads are waiting for in-flight byte budget,
            // do not backfill background downloads so active slots drain and free budget.
            if bucket == 2 && has_waiting_priority {
                continue;
            }
            let queue = match bucket {
                0 => &mut self.uploads,
                1 => &mut self.foreground_downloads,
                _ => &mut self.background_downloads,
            };
            if let Some(pos) = queue.iter().position(|item| {
                !self.in_flight_keys.contains(item.key())
                    && (self.active.is_empty()
                        || self.in_flight_bytes.saturating_add(item.estimated_bytes())
                            <= limits.max_in_flight_bytes)
            }) {
                return queue.remove(pos);
            }
        }

        // Strict Tier-3 dispatch: only when Tier-1 and Tier-2 are completely idle (0 queued,
        // 0 in-flight), at most 1 active prefetch slot (<= 8 MiB reservation), and policy allows.
        if allow_prefetch
            && self.uploads.is_empty()
            && self.foreground_downloads.is_empty()
            && self.background_downloads.is_empty()
            && self.active.is_empty()
            && let Some(pos) = self
                .prefetch_downloads
                .iter()
                .position(|item| !self.in_flight_keys.contains(item.key()))
        {
            return self.prefetch_downloads.remove(pos);
        }
        None
    }

    pub(super) fn fill_slots(
        &mut self,
        session: &mut WorkspaceSession,
        limits: BlobSyncLimits,
        allow_prefetch: bool,
        ports_factory: &mut dyn FnMut() -> Option<Ports>,
    ) {
        let max_slots = limits.max_concurrent.max(1);
        // If slots hold hanging background or prefetch downloads, preempt Tier-3 first (then
        // Tier-2) so queued priority items dispatch in the same turn.
        let active_uploads = self
            .active
            .iter()
            .filter(|t| t.meta.document.is_none())
            .count();
        let upload_bytes = (active_uploads == 0)
            .then(|| {
                self.uploads
                    .iter()
                    .find(|item| !self.in_flight_keys.contains(item.key()))
                    .map(BlobWork::estimated_bytes)
            })
            .flatten();
        let active_fg = self
            .active
            .iter()
            .filter(|t| t.meta.tier == Some(DownloadTier::Foreground))
            .count();
        let fg_bytes = (active_fg == 0)
            .then(|| {
                self.foreground_downloads
                    .iter()
                    .find(|item| !self.in_flight_keys.contains(item.key()))
                    .map(BlobWork::estimated_bytes)
            })
            .flatten();
        let mut pending_slots = 0usize;
        let mut reserved_bytes = 0usize;
        if let Some(bytes) = upload_bytes
            && self.preempt_background_for(bytes, reserved_bytes, pending_slots, limits)
        {
            pending_slots += 1;
            reserved_bytes = reserved_bytes.saturating_add(bytes);
        }
        if let Some(bytes) = fg_bytes {
            self.preempt_background_for(bytes, reserved_bytes, pending_slots, limits);
        }
        // Tier-3 must also yield immediately to any queued Tier-2 open-doc download.
        if !self.background_downloads.is_empty()
            && self
                .active
                .iter()
                .any(|t| t.meta.tier == Some(DownloadTier::Prefetch))
        {
            self.cancel_active_prefetch();
        }
        while self.active.len() < max_slots {
            let Some(item) = self.pop_next_fitting(limits, allow_prefetch) else {
                break;
            };
            let Some(ports) = self.idle_ports.pop().or_else(&mut *ports_factory) else {
                match &item {
                    BlobWork::Upload { .. } => self.uploads.push_front(item),
                    BlobWork::Download {
                        tier: DownloadTier::Foreground,
                        ..
                    } => self.foreground_downloads.push_front(item),
                    BlobWork::Download {
                        tier: DownloadTier::Background,
                        ..
                    } => self.background_downloads.push_front(item),
                    BlobWork::Download {
                        tier: DownloadTier::Prefetch,
                        ..
                    } => self.prefetch_downloads.push_front(item),
                }
                break;
            };
            let key = item.key().to_owned();
            let est = item.estimated_bytes();
            let transfer = start_transfer(session, item, ports, &self.scope, &self.workspace_id);
            self.in_flight_keys.insert(key);
            self.in_flight_bytes = self.in_flight_bytes.saturating_add(est);
            self.active.push(transfer);
        }
    }
}

/// Whether an error ends the pass so the next pass runs when the account or network allows.
pub(super) fn stops_pass(error: &RemoteError) -> bool {
    !matches!(
        error,
        RemoteError::Protocol(_) | RemoteError::UnsupportedServerVersion
    )
}

pub(super) fn set_state(session: &mut WorkspaceSession, key: &str, state: BlobUploadState) {
    if let Some((record, _)) = session.blobs.get_mut(key) {
        record.upload_state = state;
    }
}

pub(super) fn backoff_ms(retry: &BTreeMap<String, (u32, i64)>, key: &str) -> i64 {
    let attempts = retry.get(key).map_or(0, |(n, _)| *n).min(16);
    RETRY_BASE_MS
        .saturating_mul(1_i64 << attempts)
        .min(RETRY_MAX_MS)
}

pub(super) fn mark_failed_if_exhausted(
    retry: &BTreeMap<String, (u32, i64)>,
    session: &mut WorkspaceSession,
    key: &str,
) {
    if retry
        .get(key)
        .is_some_and(|(attempts, _)| *attempts >= BLOB_DOWNLOAD_MISSES_SHOWN_FAILED)
    {
        session.mark_blob_fetch_failed(key);
    }
}

pub(super) fn schedule(retry: &mut BTreeMap<String, (u32, i64)>, key: &str, at_ms: i64) {
    let entry = retry.entry(key.to_string()).or_insert((0, at_ms));
    entry.0 = entry.0.saturating_add(1);
    entry.1 = at_ms;
}

/// Severity rank of a pass-stopping error so account deletion and permission revocation are never
/// masked by quota, read-only, session expiry, rate limit, or transient network errors in the
/// same poll turn.
fn stopped_error_priority(error: &RemoteError) -> u8 {
    match error {
        RemoteError::AccountDeleted => 5,
        RemoteError::PermissionRevoked => 4,
        RemoteError::SessionExpired
        | RemoteError::ReadOnly
        | RemoteError::QuotaExceeded
        | RemoteError::SeatLimitExceeded
        | RemoteError::OwnerCannotLeave
        | RemoteError::OwnsTeamWorkspace
        | RemoteError::InvalidOrExpiredInvite
        | RemoteError::InviteAccountMismatch
        | RemoteError::AlreadyMember => 3,
        RemoteError::RateLimited { .. } => 2,
        RemoteError::TransientNetwork => 1,
        RemoteError::Protocol(_) | RemoteError::UnsupportedServerVersion => 0,
    }
}

pub(super) fn merge_stopped_error(current: &mut Option<RemoteError>, candidate: RemoteError) {
    if !stops_pass(&candidate) {
        return;
    }
    match current {
        None => *current = Some(candidate),
        Some(existing) => match (existing, candidate) {
            (
                RemoteError::RateLimited { retry_after_ms: a },
                RemoteError::RateLimited { retry_after_ms: b },
            ) => {
                *a = match (*a, b) {
                    (Some(x), Some(y)) => Some(x.max(y)),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                };
            }
            (existing, candidate)
                if stopped_error_priority(&candidate) > stopped_error_priority(existing) =>
            {
                *existing = candidate;
            }
            _ => {}
        },
    }
}

pub(super) fn retry_after_error(
    retry: &mut BTreeMap<String, (u32, i64)>,
    key: &str,
    now_ms: i64,
    error: RemoteError,
    report: &mut BlobPassReport,
) {
    let delay = match error {
        RemoteError::RateLimited {
            retry_after_ms: Some(ms),
        } => i64::try_from(ms).unwrap_or(i64::MAX),
        _ => backoff_ms(retry, key),
    };
    schedule(retry, key, now_ms.saturating_add(delay));
    merge_stopped_error(&mut report.stopped, error);
}

fn start_transfer(
    session: &mut WorkspaceSession,
    work: BlobWork,
    mut ports: Ports,
    scope: &AccountScope,
    workspace_id: &str,
) -> Transfer {
    match work {
        BlobWork::Upload { key, mime, bytes } => {
            set_state(session, &key, BlobUploadState::Uploading);
            let estimated_bytes = bytes.len();
            let (scope, workspace_id, name) = (scope.clone(), workspace_id.to_owned(), key.clone());
            Transfer {
                meta: TransferMeta {
                    key,
                    document: None,
                    address: None,
                    read_local: false,
                    tier: None,
                    estimated_bytes,
                },
                request: Box::pin(async move {
                    let result = ports
                        .0
                        .upload(&scope, &workspace_id, &name, &mime, bytes.as_ref().clone())
                        .await;
                    (ports, TransferResult::Upload(result))
                }),
            }
        }
        BlobWork::Download {
            key,
            address,
            document,
            tier,
            read_local,
            estimated_bytes,
        } => {
            let (scope, name) = (scope.clone(), key.clone());
            let saved_address = address.clone();
            Transfer {
                meta: TransferMeta {
                    key,
                    document: Some(document),
                    address: Some(saved_address),
                    read_local,
                    tier: Some(tier),
                    estimated_bytes,
                },
                request: Box::pin(async move {
                    let result = if read_local
                        && let Some(bytes) = ports.1.read_blob(&name).await
                        && matches_blob_sha256(&name, &bytes)
                    {
                        Ok(Fetched::Stored(bytes))
                    } else {
                        let source = AuthorizedBlobSource::Current(address);
                        BlobSyncQueue::download_verified(ports.0.as_mut(), &scope, &source, &name)
                            .await
                            .map(Fetched::Server)
                            .map_err(|error| match error {
                                ClientError::Remote(error) => error,
                                other => RemoteError::Protocol(other.to_string()),
                            })
                    };
                    (ports, TransferResult::Download(result))
                }),
            }
        }
    }
}
