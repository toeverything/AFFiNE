//! Bounded Undo LRU image store, cross-frame deferred GPU atlas reclamation, native background
//! decode coordination, and delivery of image/attachment bytes as downloads.

#[cfg(not(target_family = "wasm"))]
mod decode;
mod download;

#[cfg(not(target_family = "wasm"))]
pub use decode::CapturePreflightStamp;
#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) use decode::TestDecodeHooks;
pub use download::{BlobDownloadFn, DownloadOrigin, DownloadedBlob};

#[cfg(not(target_family = "wasm"))]
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Deref,
    sync::{Arc, Weak},
};

use ui::{Context, ImageId, RenderImage, Window};

#[cfg(not(target_family = "wasm"))]
use self::decode::{CompletedDecode, NativeDecodeRuntime, PreflightWaiter};
use crate::{
    PlaygroundView,
    block_flow::{ImageHeader, ImageSlot, image_slot_fingerprint},
};

/// Document dimensions of an imported image, limited to a width of 720 px.
pub(crate) fn imported_image_size(header: ImageHeader) -> (f64, f64) {
    let width = f64::from(header.width);
    let w = width.min(720.0);
    let h = (f64::from(header.height) * w / width).round().max(1.0);
    (w, h)
}

/// Maximum number of unreferenced decoded images retained for instant Undo without re-decoding.
pub(crate) const UNREFERENCED_IMAGE_CACHE_MAX_ENTRIES: usize = 16;

/// Maximum total decoded BGRA pixel bytes of unreferenced images retained for instant Undo.
pub(crate) const UNREFERENCED_IMAGE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn render_image_pixel_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|idx| image.as_bytes(idx).map(|bytes| bytes.len()))
        .sum()
}

struct ActiveDecode {
    token: u64,
    bytes: Arc<Vec<u8>>,
    #[cfg(not(target_family = "wasm"))]
    cancelled: Arc<AtomicBool>,
}

fn same_blob_bytes(a: &Arc<Vec<u8>>, b: &Arc<Vec<u8>>) -> bool {
    Arc::ptr_eq(a, b) || (a.len() == b.len() && a.as_slice() == b.as_slice())
}

fn same_settled_bytes(weak: &Weak<Vec<u8>>, bytes: &Arc<Vec<u8>>) -> bool {
    weak.upgrade()
        .is_some_and(|existing| same_blob_bytes(&existing, bytes))
}

/// Encapsulated decoded-image store for [`crate::PlaygroundView`].
///
/// Exposes read-only map lookup via [`Deref`] (never `DerefMut`) so every mutation flows
/// through [`Self::insert`], [`Self::clear`], and [`Self::reconcile`]. Retired
/// [`RenderImage`] handles are deduplicated by [`ImageId`] and released via
/// `window.drop_image(...)` only after crossing at least one frame boundary with
/// `Arc::strong_count == 1`.
#[derive(Default)]
pub(crate) struct ImageStore {
    slots: HashMap<String, ImageSlot>,
    missing_bytes: BTreeSet<String>,
    host_confirmed_missing: BTreeSet<String>,
    host_manages_blobs: bool,
    access_gen: HashMap<String, u64>,
    gen_counter: u64,
    rev: u64,
    dirty_sources: Option<BTreeSet<String>>,
    pending_dropped: HashMap<ImageId, Arc<RenderImage>>,
    pub(super) download_sink: Option<BlobDownloadFn>,
    pub(super) download_visibility: u64,
    /// Document/page scope incremented on `clear` so stale completions never write into a new page.
    scope_gen: u64,
    /// Active decode request per source; a newer slot or scope drops stale results.
    active_decodes: HashMap<String, ActiveDecode>,
    /// Weak reference to the encoded bytes of the settled slot (zero extra strong refcount).
    ready_bytes: HashMap<String, Weak<Vec<u8>>>,
    decode_counter: u64,
    #[cfg(target_family = "wasm")]
    queued_decodes: Vec<(String, Arc<Vec<u8>>, u64)>,
    #[cfg(not(target_family = "wasm"))]
    native: Option<NativeDecodeRuntime>,
    #[cfg(not(target_family = "wasm"))]
    preflight_waiters: Vec<PreflightWaiter>,
    #[cfg(not(target_family = "wasm"))]
    copy_as_image_request_seq: u64,
    #[cfg(not(target_family = "wasm"))]
    visual_capture_request_seq: u64,
}

impl Drop for ImageStore {
    fn drop(&mut self) {
        self.cancel_all_active_decodes();
    }
}

impl Deref for ImageStore {
    type Target = HashMap<String, ImageSlot>;

    fn deref(&self) -> &Self::Target {
        &self.slots
    }
}

impl ImageStore {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn for_view(
        options: &crate::PlaygroundOptions,
        cx: &mut Context<PlaygroundView>,
    ) -> Self {
        let mut store = Self::default();
        store.host_manages_blobs = options.host_manages_blobs;
        #[cfg(not(target_family = "wasm"))]
        {
            store.native = Some(NativeDecodeRuntime::new(options.form_factor, cx));
        }
        #[cfg(target_family = "wasm")]
        {
            let _ = cx;
        }
        store
    }

    pub(crate) fn host_manages_blobs(&self) -> bool {
        self.host_manages_blobs
    }

    pub(crate) fn set_host_manages_blobs(&mut self, managed: bool) -> bool {
        if self.host_manages_blobs == managed {
            return false;
        }
        self.host_manages_blobs = managed;
        true
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn next_copy_as_image_request_seq(&mut self) -> u64 {
        self.copy_as_image_request_seq = self.copy_as_image_request_seq.wrapping_add(1);
        self.copy_as_image_request_seq
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn copy_as_image_request_seq(&self) -> u64 {
        self.copy_as_image_request_seq
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn next_visual_capture_request_seq(&mut self) -> u64 {
        self.visual_capture_request_seq = self.visual_capture_request_seq.wrapping_add(1);
        self.visual_capture_request_seq
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn visual_capture_request_seq(&self) -> u64 {
        self.visual_capture_request_seq
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn set_form_factor(&mut self, form_factor: crate::FormFactor) {
        if let Some(native) = self.native.as_mut() {
            native.set_form_factor(form_factor);
        }
    }

    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn set_test_decode_hooks(&mut self, hooks: Option<Arc<TestDecodeHooks>>) {
        if let Some(native) = self.native.as_mut() {
            native.set_test_hooks(hooks);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn active_decode_token(&self, source_id: &str) -> Option<u64> {
        self.active_decodes
            .get(source_id)
            .map(|active| active.token)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn has_pending_local_decode(&self, source_id: &str) -> bool {
        self.active_decodes.contains_key(source_id)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn matches_active_decode(&self, scope: u64, source_id: &str, token: u64) -> bool {
        scope == self.scope_gen
            && self
                .active_decodes
                .get(source_id)
                .is_some_and(|active| active.token == token)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn take_completed_native_decodes(&self) -> Vec<CompletedDecode> {
        self.native
            .as_ref()
            .map(|native| native.take_completed())
            .unwrap_or_default()
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn register_preflight_waiter(
        &mut self,
        pending: BTreeMap<String, u64>,
    ) -> tokio::sync::oneshot::Receiver<()> {
        let (waiter, rx) = PreflightWaiter::new(self.scope_gen, pending);
        self.preflight_waiters.push(waiter);
        rx
    }

    fn cancel_active_decode_without_purge(&mut self, source_id: &str) -> bool {
        #[cfg(not(target_family = "wasm"))]
        if let Some(active) = self.active_decodes.remove(source_id) {
            active.cancelled.store(true, Ordering::Release);
            self.preflight_waiters
                .retain_mut(|waiter| !waiter.notify_cancelled(source_id));
            return true;
        }
        #[cfg(target_family = "wasm")]
        if self.active_decodes.remove(source_id).is_some() {
            self.queued_decodes
                .retain(|(queued, ..)| queued != source_id);
            return true;
        }
        false
    }

    fn cancel_active_decode(&mut self, source_id: &str) {
        if self.cancel_active_decode_without_purge(source_id) {
            #[cfg(not(target_family = "wasm"))]
            if let Some(native) = self.native.as_ref() {
                native.purge_cancelled();
            }
        }
    }

    fn cancel_all_active_decodes(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        {
            let had_active = !self.active_decodes.is_empty();
            for (_, active) in self.active_decodes.drain() {
                active.cancelled.store(true, Ordering::Release);
            }
            if had_active && let Some(native) = self.native.as_ref() {
                native.purge_cancelled();
            }
            for mut waiter in self.preflight_waiters.drain(..) {
                waiter.wake();
            }
        }
        #[cfg(target_family = "wasm")]
        {
            self.active_decodes.clear();
            self.queued_decodes.clear();
        }
    }

    fn insert_slot(
        &mut self,
        source_id: String,
        slot: ImageSlot,
        settled_bytes: Option<Weak<Vec<u8>>>,
        keep_active: bool,
    ) -> bool {
        self.missing_bytes.remove(&source_id);
        self.host_confirmed_missing.remove(&source_id);
        if !keep_active {
            self.cancel_active_decode(&source_id);
        }
        match settled_bytes {
            Some(weak) => {
                self.ready_bytes.insert(source_id.clone(), weak);
            }
            None => {
                self.ready_bytes.remove(&source_id);
            }
        }
        self.gen_counter = self.gen_counter.wrapping_add(1);
        self.access_gen.insert(source_id.clone(), self.gen_counter);
        let old_fp = image_slot_fingerprint(&self.slots, &source_id);
        let new_fp = slot.fingerprint();
        let changed = old_fp != new_fp;
        let new_id = match &slot {
            ImageSlot::Ready(img) => Some(img.id),
            _ => None,
        };
        if let Some(ImageSlot::Ready(old)) = self.slots.insert(source_id.clone(), slot)
            && Some(old.id) != new_id
        {
            self.queue_retired(old);
        }
        if changed {
            self.rev = self.rev.wrapping_add(1);
            if let Some(dirty) = &mut self.dirty_sources {
                dirty.insert(source_id);
            }
        }
        changed
    }

    /// Whether a download reaches the user: the Web saves files itself, and a native host
    /// needs a registered callback.
    pub(crate) fn can_deliver_downloads(&self) -> bool {
        cfg!(target_family = "wasm") || self.download_sink.is_some()
    }

    pub(crate) fn queue_retired(&mut self, img: Arc<RenderImage>) {
        self.pending_dropped.entry(img.id).or_insert(img);
    }

    /// Queue a standalone rasterized [`RenderImage`] (such as an evicted PDF page or thumbnail)
    /// for cross-frame `window.drop_image` GPU reclamation.
    pub(crate) fn retire_render_image(&mut self, img: Arc<RenderImage>) {
        self.queue_retired(img);
    }

    pub(crate) fn rev(&self) -> u64 {
        self.rev
    }

    pub(crate) fn discard_dirty_tracking(&mut self) {
        self.dirty_sources = None;
    }

    pub(crate) fn take_dirty_sources(&mut self) -> Option<BTreeSet<String>> {
        self.dirty_sources.replace(BTreeSet::new())
    }

    /// Insert or replace an image slot, queueing any superseded decoded [`RenderImage`]
    /// for cross-frame GPU atlas reclamation. Returns `true` when the visual slot changed.
    pub(crate) fn insert(&mut self, source_id: String, slot: ImageSlot) -> bool {
        self.insert_slot(source_id, slot, None, false)
    }

    /// Mark a source with no bytes yet, so an arrival can replace its error placeholder.
    pub(crate) fn mark_missing(&mut self, source_id: String) -> bool {
        if self.missing_bytes.contains(&source_id) {
            return false;
        }
        let changed = self.insert(source_id.clone(), ImageSlot::Unavailable);
        self.missing_bytes.insert(source_id);
        changed
    }

    /// Mark a source explicitly confirmed missing by the host, so `needs_decode` stays true
    /// if bytes arrive on a later retry while `clear_auto_missing` preserves the failure.
    pub(crate) fn mark_host_missing(&mut self, source_id: String) -> bool {
        let changed = if self.missing_bytes.contains(&source_id) {
            false
        } else {
            self.insert(source_id.clone(), ImageSlot::Unavailable)
        };
        self.missing_bytes.insert(source_id.clone());
        self.host_confirmed_missing.insert(source_id);
        changed
    }

    pub(crate) fn has_host_confirmed_missing(&self) -> bool {
        !self.host_confirmed_missing.is_empty()
    }

    /// Reconcile host-confirmed cloud failures against the active page's currently failed keys:
    /// keys in `active_failed` are marked host-missing, while previously host-confirmed keys no
    /// longer in `active_failed` (and still without bytes) are removed back to default Loading.
    pub(crate) fn reconcile_host_missing(
        &mut self,
        active_failed: &BTreeSet<String>,
        blobs: &crate::room_client::BlobMap,
    ) -> bool {
        let revoked: Vec<String> = self
            .host_confirmed_missing
            .iter()
            .filter(|key| !active_failed.contains(*key) && blobs.get(key.as_str()).is_none())
            .cloned()
            .collect();
        let mut changed = false;
        for key in revoked {
            self.remove(&key);
            changed = true;
        }
        for key in active_failed {
            if blobs.get(key.as_str()).is_none() {
                changed |= self.mark_host_missing(key.clone());
            }
        }
        changed
    }

    /// Release auto-marked missing slots back to the loading state when an async host takes over,
    /// preserving any slots explicitly confirmed missing by the host.
    pub(crate) fn clear_auto_missing(&mut self) -> bool {
        let auto_missing: Vec<_> = self
            .missing_bytes
            .iter()
            .filter(|id| !self.host_confirmed_missing.contains(*id))
            .cloned()
            .collect();
        let mut changed = false;
        for source_id in auto_missing {
            if matches!(self.slots.get(&source_id), Some(ImageSlot::Unavailable)) {
                self.remove(&source_id);
                changed = true;
            } else {
                self.missing_bytes.remove(&source_id);
            }
        }
        changed
    }

    pub(crate) fn needs_decode(&self, source_id: &str) -> bool {
        !self.slots.contains_key(source_id) || self.missing_bytes.contains(source_id)
    }

    fn dispatch_decode(
        &mut self,
        source_id: String,
        bytes: &Arc<Vec<u8>>,
        preserve_ready: bool,
    ) -> bool {
        let loading_slot = match crate::block_flow::probe_image_header_status(bytes) {
            crate::block_flow::ImageHeaderProbe::Header(header) => {
                ImageSlot::Loading(Some((header.width, header.height)))
            }
            crate::block_flow::ImageHeaderProbe::OverBudget(_) => ImageSlot::Loading(None),
            crate::block_flow::ImageHeaderProbe::Invalid => {
                return self.insert_slot(source_id, ImageSlot::Unavailable, None, false);
            }
        };
        self.cancel_active_decode(&source_id);
        self.ready_bytes.remove(&source_id);
        let slot_changed =
            if preserve_ready && matches!(self.slots.get(&source_id), Some(ImageSlot::Ready(_))) {
                false
            } else {
                self.insert_slot(source_id.clone(), loading_slot, None, true)
            };
        self.decode_counter = self.decode_counter.wrapping_add(1);
        let token = self.decode_counter;
        #[cfg(target_family = "wasm")]
        {
            self.active_decodes.insert(
                source_id.clone(),
                ActiveDecode {
                    token,
                    bytes: Arc::clone(bytes),
                },
            );
            self.queued_decodes
                .push((source_id, Arc::clone(bytes), token));
            let _ = slot_changed;
            true
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let cancelled = Arc::new(AtomicBool::new(false));
            self.active_decodes.insert(
                source_id.clone(),
                ActiveDecode {
                    token,
                    bytes: Arc::clone(bytes),
                    cancelled: Arc::clone(&cancelled),
                },
            );
            if let Some(native) = self.native.as_ref() {
                native.enqueue(
                    self.scope_gen,
                    source_id,
                    token,
                    Arc::clone(bytes),
                    cancelled,
                );
            }
            slot_changed
        }
    }

    /// Decode `bytes` into the slot of `source_id`. Identical bytes that are already in flight
    /// or settled are skipped. Invalid signatures fail immediately. Natively, valid bytes enter
    /// `Loading` with their probed header size and dispatch to the background executor right away.
    /// On the Web, they queue for [`PlaygroundView::start_queued_image_decodes`].
    pub(crate) fn decode_into_slot(&mut self, source_id: String, bytes: &Arc<Vec<u8>>) -> bool {
        if self
            .active_decodes
            .get(&source_id)
            .is_some_and(|active| same_blob_bytes(&active.bytes, bytes))
        {
            return false;
        }
        if !self.missing_bytes.contains(&source_id)
            && matches!(
                self.slots.get(&source_id),
                Some(ImageSlot::Ready(_) | ImageSlot::Unavailable)
            )
            && self
                .ready_bytes
                .get(&source_id)
                .is_some_and(|existing| same_settled_bytes(existing, bytes))
        {
            return false;
        }
        self.dispatch_decode(source_id, bytes, false)
    }

    /// Explicitly re-decode `bytes` for `source_id`, keeping an existing `Ready` image visible
    /// until the fresh decode completes so Reload avoids flashing back to a placeholder.
    pub(crate) fn reload_from_bytes(&mut self, source_id: String, bytes: &Arc<Vec<u8>>) -> bool {
        self.dispatch_decode(source_id, bytes, true)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn finish_decode(
        &mut self,
        scope: u64,
        source_id: String,
        token: u64,
        image: Option<Arc<RenderImage>>,
    ) -> bool {
        if !self.matches_active_decode(scope, &source_id, token) {
            return false;
        }
        let Some(active) = self.active_decodes.remove(&source_id) else {
            return false;
        };
        let slot = image.map_or(ImageSlot::Unavailable, ImageSlot::Ready);
        let changed = self.insert_slot(
            source_id.clone(),
            slot,
            Some(Arc::downgrade(&active.bytes)),
            true,
        );
        self.preflight_waiters
            .retain_mut(|waiter| !waiter.notify_terminal(scope, &source_id, token));
        changed
    }

    /// Remove one image slot by `source_id`, queueing any decoded [`RenderImage`] for GPU reclamation.
    pub(crate) fn remove(&mut self, source_id: &str) {
        self.missing_bytes.remove(source_id);
        self.host_confirmed_missing.remove(source_id);
        self.cancel_active_decode(source_id);
        self.ready_bytes.remove(source_id);
        self.access_gen.remove(source_id);
        let old_fp = image_slot_fingerprint(&self.slots, source_id);
        if let Some(ImageSlot::Ready(old)) = self.slots.remove(source_id) {
            self.queue_retired(old);
        }
        if old_fp != ImageSlot::ABSENT {
            self.rev = self.rev.wrapping_add(1);
            if let Some(dirty) = &mut self.dirty_sources {
                dirty.insert(source_id.to_string());
            }
        }
    }

    /// Clear all slots on document switch and queue every decoded image for GPU reclamation.
    pub(crate) fn clear(&mut self) {
        let had_entries = !self.slots.is_empty();
        self.scope_gen = self.scope_gen.wrapping_add(1);
        let retired: Vec<Arc<RenderImage>> = self
            .slots
            .drain()
            .filter_map(|(_, slot)| match slot {
                ImageSlot::Ready(img) => Some(img),
                _ => None,
            })
            .collect();
        for img in retired {
            self.queue_retired(img);
        }
        self.missing_bytes.clear();
        self.host_confirmed_missing.clear();
        self.access_gen.clear();
        self.ready_bytes.clear();
        self.cancel_all_active_decodes();
        self.discard_dirty_tracking();
        if had_entries {
            self.rev = self.rev.wrapping_add(1);
        }
    }

    /// Reconcile cached images against the active page's `referenced` blob set using the
    /// default bounded Undo LRU budget (`<= 16` entries and `<= 64 MiB`).
    pub(crate) fn reconcile(&mut self, referenced: &BTreeSet<String>) {
        self.reconcile_with_limits(
            referenced,
            UNREFERENCED_IMAGE_CACHE_MAX_ENTRIES,
            UNREFERENCED_IMAGE_CACHE_MAX_BYTES,
        );
    }

    pub(crate) fn reconcile_with_limits(
        &mut self,
        referenced: &BTreeSet<String>,
        max_entries: usize,
        max_bytes: usize,
    ) {
        self.gen_counter = self.gen_counter.wrapping_add(1);
        let generation = self.gen_counter;
        for source_id in referenced {
            self.access_gen.insert(source_id.clone(), generation);
        }

        let mut unreferenced_placeholders = Vec::new();
        let mut unreferenced_ready: Vec<(u64, String, usize)> = Vec::new();
        for (source_id, slot) in &self.slots {
            if referenced.contains(source_id) {
                continue;
            }
            match slot {
                ImageSlot::Ready(img) => {
                    let last_gen = self.access_gen.get(source_id).copied().unwrap_or(0);
                    unreferenced_ready.push((
                        last_gen,
                        source_id.clone(),
                        render_image_pixel_bytes(img),
                    ));
                }
                ImageSlot::Loading(_) | ImageSlot::Unavailable => {
                    unreferenced_placeholders.push(source_id.clone());
                }
            }
        }

        let mut cancelled_any = false;
        for source_id in unreferenced_placeholders {
            self.slots.remove(&source_id);
            self.missing_bytes.remove(&source_id);
            self.host_confirmed_missing.remove(&source_id);
            self.access_gen.remove(&source_id);
            self.ready_bytes.remove(&source_id);
            cancelled_any |= self.cancel_active_decode_without_purge(&source_id);
        }
        self.missing_bytes
            .retain(|source_id| referenced.contains(source_id));
        self.host_confirmed_missing
            .retain(|source_id| referenced.contains(source_id));
        let unreferenced_active: Vec<String> = self
            .active_decodes
            .keys()
            .filter(|source_id| !referenced.contains(*source_id))
            .cloned()
            .collect();
        for source_id in unreferenced_active {
            cancelled_any |= self.cancel_active_decode_without_purge(&source_id);
        }
        #[cfg(not(target_family = "wasm"))]
        if cancelled_any && let Some(native) = self.native.as_ref() {
            native.purge_cancelled();
        }
        #[cfg(target_family = "wasm")]
        let _ = cancelled_any;

        // Most-recently-used first; tie-break deterministically by source_id.
        unreferenced_ready.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let mut kept_entries = 0_usize;
        let mut kept_bytes = 0_usize;
        for (_, source_id, pixel_bytes) in unreferenced_ready {
            let fits_entries = kept_entries < max_entries;
            let fits_bytes = kept_bytes.saturating_add(pixel_bytes) <= max_bytes;
            if fits_entries && fits_bytes {
                kept_entries += 1;
                kept_bytes = kept_bytes.saturating_add(pixel_bytes);
            } else {
                if let Some(ImageSlot::Ready(img)) = self.slots.remove(&source_id) {
                    self.queue_retired(img);
                }
                self.ready_bytes.remove(&source_id);
                self.access_gen.remove(&source_id);
            }
        }

        let slots = &self.slots;
        self.access_gen
            .retain(|source_id, _| slots.contains_key(source_id) || referenced.contains(source_id));
    }

    /// Drain retired images at the head of `PlaygroundView::render`, strictly before any
    /// `paint_image` call in the frame. Because items retired during the frame are queued after
    /// this call runs, each retired image naturally crosses at least one frame boundary before it
    /// is released. An image is dropped only once it is no longer active in any slot and has
    /// `Arc::strong_count == 1`.
    pub(crate) fn drain_pending_dropped(&mut self, window: &mut Window) {
        if self.pending_dropped.is_empty() {
            return;
        }
        let active_ids: HashSet<ImageId> = self
            .slots
            .values()
            .filter_map(|slot| match slot {
                ImageSlot::Ready(img) => Some(img.id),
                _ => None,
            })
            .collect();
        let queued = std::mem::take(&mut self.pending_dropped);
        for (id, img) in queued {
            if active_ids.contains(&id) {
                continue;
            }
            if Arc::strong_count(&img) == 1 {
                let _ = window.drop_image(img);
            } else {
                self.pending_dropped.insert(id, img);
            }
        }
    }

    pub(crate) fn has_droppable_pending(&self) -> bool {
        self.pending_dropped
            .values()
            .any(|img| Arc::strong_count(img) == 1)
    }

    #[cfg(test)]
    pub(crate) fn pending_dropped_count(&self) -> usize {
        self.pending_dropped.len()
    }

    #[cfg(test)]
    pub(crate) fn pending_dropped_contains(&self, id: ImageId) -> bool {
        self.pending_dropped.contains_key(&id)
    }

    #[cfg(test)]
    pub(crate) fn reset_pending_for_test(&mut self) {
        self.pending_dropped.clear();
    }

    #[cfg(test)]
    pub(crate) fn dirty_sources_len_for_test(&self) -> Option<usize> {
        self.dirty_sources.as_ref().map(BTreeSet::len)
    }
}

impl PlaygroundView {
    /// Start the browser decodes that [`ImageStore::decode_into_slot`] queued. Native decodes
    /// dispatch immediately on enqueue rather than waiting for `render`.
    pub(crate) fn start_queued_image_decodes(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_family = "wasm")]
        for (source_id, bytes, number) in std::mem::take(&mut self.images.queued_decodes) {
            if !self
                .images
                .active_decodes
                .get(&source_id)
                .is_some_and(|active| active.token == number)
            {
                continue;
            }
            cx.spawn(async move |view, cx| {
                let image = crate::block_flow::decode_image_async(bytes).await;
                view.update(cx, |view, cx| {
                    if view
                        .images
                        .active_decodes
                        .get(&source_id)
                        .is_some_and(|active| active.token == number)
                        && let Some(active) = view.images.active_decodes.remove(&source_id)
                    {
                        view.capture_reading_anchor();
                        let slot = image.map_or(ImageSlot::Unavailable, ImageSlot::Ready);
                        view.images.insert_slot(
                            source_id,
                            slot,
                            Some(Arc::downgrade(&active.bytes)),
                            true,
                        );
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        #[cfg(not(target_family = "wasm"))]
        let _ = cx;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use image::{Frame, RgbaImage};
    use ui::{
        AppContext as _, Application, HeadlessPlatform, RenderImage, WindowBounds, WindowHandle,
        WindowOptions, bounds, point, px, size,
    };

    use super::*;
    use crate::{DocState, PlaygroundOptions, PlaygroundView, theme::register_bundled_fonts};

    /// A small valid PNG with more ancillary chunks than the header probe reads.
    pub(crate) fn over_budget_png() -> Vec<u8> {
        let png = crate::showcase::showcase_gradient_png();
        let private_chunk = b"\0\0\0\0prVt\xA6\x87\x8C\x49";
        [&png[..33], &private_chunk.repeat(1025), &png[33..]].concat()
    }

    fn synthetic_render_image(width: u32, height: u32) -> Arc<RenderImage> {
        let buf = RgbaImage::from_pixel(width, height, image::Rgba([12, 34, 56, 255]));
        Arc::new(RenderImage::new(vec![Frame::new(buf)]))
    }

    fn with_headless_view(f: impl FnOnce(&ui::ApplicationHandle, &WindowHandle<PlaygroundView>)) {
        let platform = HeadlessPlatform::new(640, 480, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let app = Application::with_platform(platform).run_embedded(move |cx| {
            register_bundled_fonts(cx).expect("register bundled fonts");
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds(
                            point(px(0.0), px(0.0)),
                            size(px(640.0), px(480.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|cx| PlaygroundView::with_options(PlaygroundOptions::default(), cx))
                    },
                )
                .expect("open headless window");
            *handle_out.borrow_mut() = Some(window);
        });
        let window = handle_cell.borrow_mut().take().expect("window handle");
        f(&app, &window);
    }

    #[test]
    fn image_store_evicts_over_budget_preserves_undo_dedupes_shared_arc_and_waits_for_next_frame() {
        with_headless_view(|app, window| {
            let shared_img = synthetic_render_image(8, 8);
            let shared_id = shared_img.id;
            let img_a = synthetic_render_image(8, 8);
            let img_b = synthetic_render_image(8, 8);
            let id_a = img_a.id;
            let id_b = img_b.id;

            app.update(|cx| {
                window
                    .update(cx, |view, _window, cx| {
                        view.images.clear();
                        view.images.reset_pending_for_test();

                        view.images
                            .insert("blob-a".into(), ImageSlot::Ready(img_a));
                        view.images
                            .reconcile_with_limits(&BTreeSet::from(["blob-a".into()]), 2, 1024);

                        view.images
                            .insert("blob-b".into(), ImageSlot::Ready(img_b));
                        view.images
                            .reconcile_with_limits(&BTreeSet::from(["blob-b".into()]), 2, 1024);

                        // Both slots point to the SAME Arc<RenderImage>.
                        view.images.insert(
                            "shared-1".into(),
                            ImageSlot::Ready(Arc::clone(&shared_img)),
                        );
                        view.images.insert(
                            "shared-2".into(),
                            ImageSlot::Ready(Arc::clone(&shared_img)),
                        );
                        // Unreferencing blob-a and blob-b stays within Undo budget (2 <= 2).
                        view.images.reconcile_with_limits(
                            &BTreeSet::from(["shared-1".into(), "shared-2".into()]),
                            2,
                            1024,
                        );
                        assert!(
                            matches!(view.images.get("blob-a"), Some(ImageSlot::Ready(i)) if i.id == id_a)
                        );
                        assert_eq!(view.images.pending_dropped_count(), 0);

                        // Undo re-referencing blob-a reuses the exact cached RenderImage.
                        view.images.reconcile_with_limits(
                            &BTreeSet::from([
                                "blob-a".into(),
                                "shared-1".into(),
                                "shared-2".into(),
                            ]),
                            2,
                            1024,
                        );
                        assert!(
                            matches!(view.images.get("blob-a"), Some(ImageSlot::Ready(i)) if i.id == id_a)
                        );

                        // Document switch clears all slots; shared-1 and shared-2 deduplicate by ImageId
                        // so pending_dropped holds only ONE Arc for shared_id (no strong_count==2 deadlock).
                        let mut next_doc = DocState::new("next-doc", 7).expect("doc state");
                        if let Some(page) = next_doc.workspace.page_mut("next-doc") {
                            let _ = page.add_block(
                                "p-next",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "hello".into(),
                                },
                                None,
                                None,
                                1,
                            );
                        }
                        view.set_document(next_doc, cx);
                        assert!(view.images.is_empty());
                        assert!(view.images.pending_dropped_contains(id_a));
                        assert!(view.images.pending_dropped_contains(id_b));
                        assert!(view.images.pending_dropped_contains(shared_id));
                        assert_eq!(view.images.pending_dropped_count(), 3);
                    })
                    .expect("update view");
            });

            // While local `shared_img` is still held externally (strong_count == 2), frame-head
            // drain reclaims `img_a` and `img_b` but keeps `shared_id` queued.
            app.update(|cx| {
                window
                    .update(cx, |view, window, _cx| {
                        view.images.drain_pending_dropped(window);
                        assert_eq!(view.images.pending_dropped_count(), 1);
                        assert!(view.images.pending_dropped_contains(shared_id));
                    })
                    .expect("drain with external hold");
            });

            // Drop external handle so only pending_dropped owns shared_img (strong_count == 1).
            drop(shared_img);

            // Next frame-head drain reclaims shared_img; an image retired AFTER frame-head drain
            // stays queued until the following frame-head drain.
            app.update(|cx| {
                window
                    .update(cx, |view, window, _cx| {
                        let same_frame_img = synthetic_render_image(4, 4);
                        let same_frame_id = same_frame_img.id;
                        view.images.drain_pending_dropped(window);
                        assert_eq!(view.images.pending_dropped_count(), 0);

                        view.images
                            .insert("same-frame".into(), ImageSlot::Ready(same_frame_img));
                        view.images.clear();
                        assert!(view.images.pending_dropped_contains(same_frame_id));
                        // Still queued until next frame-head drain_pending_dropped runs.
                        assert_eq!(view.images.pending_dropped_count(), 1);
                        view.images.drain_pending_dropped(window);
                        assert_eq!(view.images.pending_dropped_count(), 0);
                    })
                    .expect("drain dropped images");
            });
        });
    }

    #[test]
    fn active_page_refresh_clears_stale_directory_snapshot_and_republishes_when_inactive() {
        use blocksuite_editor::WorkspaceDocDirectory as _;

        with_headless_view(|app, window| {
            app.update(|cx| {
                window
                    .update(cx, |view, _w, cx| {
                        let mut doc = DocState::new("ws-dir-test", 11).expect("doc state");
                        doc.workspace
                            .create_page("page-a", "Page A", 1)
                            .expect("create page-a");
                        doc.workspace
                            .create_page("page-b", "Page B", 1)
                            .expect("create page-b");
                        if let Some(pa) = doc.workspace.page_mut("page-a") {
                            let _ = pa.add_block(
                                "pa-root",
                                BlockSpec::Page {
                                    title: "Page A".into(),
                                },
                                None,
                                None,
                                1,
                            );
                            let _ = pa.add_block(
                                "pa-note",
                                BlockSpec::Note { xywh: None },
                                Some("pa-root"),
                                None,
                                1,
                            );
                            let _ = pa.add_block(
                                "pa-p1",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "initial A".into(),
                                },
                                Some("pa-note"),
                                None,
                                1,
                            );
                        }
                        if let Some(pb) = doc.workspace.page_mut("page-b") {
                            let _ = pb.add_block(
                                "pb-root",
                                BlockSpec::Page {
                                    title: "Page B".into(),
                                },
                                None,
                                None,
                                1,
                            );
                            let _ = pb.add_block(
                                "pb-note",
                                BlockSpec::Note { xywh: None },
                                Some("pb-root"),
                                None,
                                1,
                            );
                        }
                        view.set_document(doc, cx);

                        // Switch to page-b so page-a becomes non-active and caches its PageSnapshot.
                        view.page_id = Some("page-b".into());
                        view.refresh_document();
                        let id_a = crate::directory::EditorDocId::new("page-a");
                        assert!(
                            view.default_doc_directory.doc_snapshot(&id_a).is_some(),
                            "non-active page-a should publish its snapshot"
                        );

                        // Switch back to page-a (now active): stale directory snapshot must be cleared.
                        view.page_id = Some("page-a".into());
                        view.refresh_document();
                        assert!(
                            view.default_doc_directory.doc_snapshot(&id_a).is_none(),
                            "active page-a must clear stale directory snapshot instead of cloning"
                        );

                        // Mutate page-a, then switch to page-b: directory must republish fresh snapshot.
                        if let Some(pa) = view.state.workspace.page_mut("page-a") {
                            let _ = pa.add_block(
                                "pa-p2",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "updated A".into(),
                                },
                                Some("pa-note"),
                                None,
                                2,
                            );
                        }
                        view.page_id = Some("page-b".into());
                        view.refresh_document();
                        let republished = view
                            .default_doc_directory
                            .doc_snapshot(&id_a)
                            .expect("republished snapshot");
                        assert!(
                            republished.block("pa-p2").is_some(),
                            "republished snapshot must contain latest edit"
                        );
                    })
                    .expect("verify directory snapshot lifecycle");
            });
        });
    }

    #[test]
    fn reconcile_drops_the_slot_and_the_queued_decode_of_unreferenced_sources() {
        let mut store = ImageStore::new();
        let bytes = Arc::new(Vec::new());
        #[cfg(not(target_family = "wasm"))]
        let mut flags = Vec::new();
        for (number, source_id) in [(1, "kept"), (2, "gone")] {
            store.insert(source_id.into(), ImageSlot::Loading(None));
            #[cfg(not(target_family = "wasm"))]
            {
                let cancelled = Arc::new(AtomicBool::new(false));
                flags.push((source_id, Arc::clone(&cancelled)));
                store.active_decodes.insert(
                    source_id.into(),
                    ActiveDecode {
                        token: number,
                        bytes: bytes.clone(),
                        cancelled,
                    },
                );
            }
            #[cfg(target_family = "wasm")]
            {
                store.active_decodes.insert(
                    source_id.into(),
                    ActiveDecode {
                        token: number,
                        bytes: bytes.clone(),
                    },
                );
                store
                    .queued_decodes
                    .push((source_id.into(), bytes.clone(), number));
            }
        }
        store.reconcile(&BTreeSet::from(["kept".to_string()]));
        assert!(store.contains_key("kept"));
        assert!(!store.contains_key("gone"));
        assert!(store.active_decodes.contains_key("kept"));
        assert!(!store.active_decodes.contains_key("gone"));
        #[cfg(not(target_family = "wasm"))]
        {
            assert!(!flags[0].1.load(Ordering::Acquire));
            assert!(flags[1].1.load(Ordering::Acquire));
        }
        #[cfg(target_family = "wasm")]
        {
            let queued: Vec<&str> = store
                .queued_decodes
                .iter()
                .map(|(source_id, ..)| source_id.as_str())
                .collect();
            assert_eq!(queued, ["kept"]);
        }
    }
}
