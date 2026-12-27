//! Bounded Undo LRU image store, cross-frame deferred GPU atlas reclamation, native background
//! decode coordination, and delivery of image/attachment bytes as downloads.

#[cfg(not(target_family = "wasm"))]
mod decode;
mod download;
mod lifecycle;
#[cfg(test)]
pub(crate) mod tests;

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
    collections::{BTreeSet, HashMap},
    ops::Deref,
    sync::{Arc, Weak},
};

use ui::{Context, ImageId, RenderImage};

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
}
