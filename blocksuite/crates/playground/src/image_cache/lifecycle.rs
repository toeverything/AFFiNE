//! Decode dispatch, completion, Undo LRU eviction, and cross-frame GPU atlas reclamation for
//! [`super::ImageStore`].

#[cfg(not(target_family = "wasm"))]
use std::sync::atomic::AtomicBool;
use std::{
    collections::{BTreeSet, HashSet},
    sync::{Arc, Weak},
};

use ui::{Context, ImageId, RenderImage, Window};

use super::{
    ActiveDecode, ImageStore, UNREFERENCED_IMAGE_CACHE_MAX_BYTES,
    UNREFERENCED_IMAGE_CACHE_MAX_ENTRIES, render_image_pixel_bytes,
};
use crate::{
    PlaygroundView,
    block_flow::{ImageSlot, image_slot_fingerprint},
};

fn same_blob_bytes(a: &Arc<Vec<u8>>, b: &Arc<Vec<u8>>) -> bool {
    Arc::ptr_eq(a, b) || (a.len() == b.len() && a.as_slice() == b.as_slice())
}

fn same_settled_bytes(weak: &Weak<Vec<u8>>, bytes: &Arc<Vec<u8>>) -> bool {
    weak.upgrade()
        .is_some_and(|existing| same_blob_bytes(&existing, bytes))
}

impl ImageStore {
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
