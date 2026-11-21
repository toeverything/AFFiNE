//! Bounded Undo LRU image store, cross-frame deferred GPU atlas reclamation, and delivery of
//! image and attachment bytes to the host as file downloads.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Deref,
    sync::Arc,
};

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::read::BlockContent;
use ui::{Context, ImageId, RenderImage, Window};

use crate::{PlaygroundView, block_flow::ImageSlot};

/// Maximum number of unreferenced decoded images retained for instant Undo without re-decoding.
pub(crate) const UNREFERENCED_IMAGE_CACHE_MAX_ENTRIES: usize = 16;

/// Maximum total decoded BGRA pixel bytes of unreferenced images retained for instant Undo.
pub(crate) const UNREFERENCED_IMAGE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn render_image_pixel_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|idx| image.as_bytes(idx).map(|bytes| bytes.len()))
        .sum()
}

/// Media or attachment bytes that the host receives when the user downloads a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedBlob {
    pub source_id: String,
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Return true only after the host saves the file. Cancellation and errors return false.
pub type BlobDownloadFn =
    Box<dyn FnMut(DownloadedBlob, DownloadOrigin, &mut ui::App) -> ui::Task<bool>>;

/// One visit to a page in a visible editor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DownloadOrigin {
    page: u64,
    visibility: u64,
}

fn image_ext_and_mime(bytes: &[u8]) -> (&'static str, &'static str) {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("png", "image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("jpg", "image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("gif", "image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        ("webp", "image/webp")
    } else if bytes.starts_with(b"BM") {
        ("bmp", "image/bmp")
    } else {
        ("bin", "application/octet-stream")
    }
}

/// Save the blob through a browser `<a download>` click.
#[cfg(target_family = "wasm")]
fn web_download(blob: &DownloadedBlob) -> bool {
    use wasm_bindgen::JsCast;
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return false;
    };
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(blob.bytes.as_slice()).into());
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type(&blob.mime_type);
    let Ok(file) = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag) else {
        return false;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&file) else {
        return false;
    };
    let clicked = document
        .create_element("a")
        .ok()
        .and_then(|el| el.dyn_into::<web_sys::HtmlAnchorElement>().ok())
        .map(|anchor| {
            anchor.set_href(&url);
            anchor.set_download(&blob.filename);
            anchor.click();
        })
        .is_some();
    let _ = web_sys::Url::revoke_object_url(&url);
    clicked
}

#[cfg(not(target_family = "wasm"))]
fn web_download(_: &DownloadedBlob) -> bool {
    false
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
    access_gen: HashMap<String, u64>,
    gen_counter: u64,
    rev: u64,
    dirty_sources: Option<BTreeSet<String>>,
    pending_dropped: HashMap<ImageId, Arc<RenderImage>>,
    download_sink: Option<BlobDownloadFn>,
    download_visibility: u64,
    /// Number of the browser decode that each source waits for; a newer slot drops its result.
    decodes_in_flight: HashMap<String, u64>,
    decode_counter: u64,
    queued_decodes: Vec<(String, Arc<Vec<u8>>, u64)>,
}

impl Deref for ImageStore {
    type Target = HashMap<String, ImageSlot>;

    fn deref(&self) -> &Self::Target {
        &self.slots
    }
}

impl ImageStore {
    pub(crate) fn new() -> Self {
        Self::default()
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
        self.missing_bytes.remove(&source_id);
        self.decodes_in_flight.remove(&source_id);
        self.gen_counter = self.gen_counter.wrapping_add(1);
        self.access_gen.insert(source_id.clone(), self.gen_counter);
        let old_fp = self
            .slots
            .get(&source_id)
            .map_or((0, 0), ImageSlot::fingerprint);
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

    /// Mark a source with no bytes yet, so an arrival can replace its error placeholder.
    pub(crate) fn mark_missing(&mut self, source_id: String) -> bool {
        if self.missing_bytes.contains(&source_id) {
            return false;
        }
        let changed = self.insert(source_id.clone(), ImageSlot::Unavailable);
        self.missing_bytes.insert(source_id);
        changed
    }

    pub(crate) fn needs_decode(&self, source_id: &str) -> bool {
        !self.slots.contains_key(source_id) || self.missing_bytes.contains(source_id)
    }

    /// Decode `bytes` into the slot of `source_id`. Natively this decodes now. On the Web a
    /// bad header fails now, and the slot shows `Loading` until
    /// [`PlaygroundView::start_queued_image_decodes`] gets the browser decode. Returns `true`
    /// when the slot changed or a decode waits for the next draw.
    pub(crate) fn decode_into_slot(&mut self, source_id: String, bytes: &Arc<Vec<u8>>) -> bool {
        #[cfg(not(target_family = "wasm"))]
        let slot = crate::block_flow::decode_image(bytes);
        #[cfg(target_family = "wasm")]
        let slot = None;
        if !cfg!(target_family = "wasm") || crate::block_flow::probe_image_header(bytes).is_none() {
            return self.insert(
                source_id,
                slot.map_or(ImageSlot::Unavailable, ImageSlot::Ready),
            );
        }
        self.insert(source_id.clone(), ImageSlot::Loading);
        self.decode_counter += 1;
        self.decodes_in_flight
            .insert(source_id.clone(), self.decode_counter);
        self.queued_decodes
            .push((source_id, bytes.clone(), self.decode_counter));
        // The caller draws the view again, and the draw starts the decode.
        true
    }

    /// Remove one image slot by `source_id`, queueing any decoded [`RenderImage`] for GPU reclamation.
    pub(crate) fn remove(&mut self, source_id: &str) {
        self.missing_bytes.remove(source_id);
        self.decodes_in_flight.remove(source_id);
        self.access_gen.remove(source_id);
        let old_fp = self
            .slots
            .get(source_id)
            .map_or((0, 0), ImageSlot::fingerprint);
        if let Some(ImageSlot::Ready(old)) = self.slots.remove(source_id) {
            self.queue_retired(old);
        }
        if old_fp != (0, 0) {
            self.rev = self.rev.wrapping_add(1);
            if let Some(dirty) = &mut self.dirty_sources {
                dirty.insert(source_id.to_string());
            }
        }
    }

    /// Clear all slots on document switch and queue every decoded image for GPU reclamation.
    pub(crate) fn clear(&mut self) {
        let had_entries = !self.slots.is_empty();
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
        self.access_gen.clear();
        self.decodes_in_flight.clear();
        self.queued_decodes.clear();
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
                ImageSlot::Loading | ImageSlot::Unavailable => {
                    unreferenced_placeholders.push(source_id.clone());
                }
            }
        }

        for source_id in unreferenced_placeholders {
            self.slots.remove(&source_id);
            self.access_gen.remove(&source_id);
            self.decodes_in_flight.remove(&source_id);
        }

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
    /// Start the browser decodes that [`ImageStore::decode_into_slot`] queued. A decode that
    /// fills its slot keeps the reading anchor and draws the view again.
    pub(crate) fn start_queued_image_decodes(&mut self, cx: &mut Context<Self>) {
        for (source_id, bytes, number) in std::mem::take(&mut self.images.queued_decodes) {
            cx.spawn(async move |view, cx| {
                let image = crate::block_flow::decode_image_async(bytes).await;
                view.update(cx, |view, cx| {
                    if view.images.decodes_in_flight.get(&source_id) == Some(&number) {
                        view.capture_reading_anchor();
                        let slot = image.map_or(ImageSlot::Unavailable, ImageSlot::Ready);
                        view.images.insert(source_id, slot);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Register the host callback that saves downloaded media or attachment bytes; `None` hides
    /// `Download` on hosts without a browser.
    pub fn set_on_blob_download(&mut self, callback: Option<BlobDownloadFn>) {
        self.images.download_sink = callback;
    }

    /// Invalidate pending messages when the host hides the editor. The file writes continue.
    pub fn invalidate_download_feedback(&mut self) {
        self.images.download_visibility = self.images.download_visibility.wrapping_add(1);
    }

    pub fn download_origin(&self) -> DownloadOrigin {
        DownloadOrigin {
            page: self.page_generation(),
            visibility: self.images.download_visibility,
        }
    }

    /// Whether `source_id` has non-empty bytes cached in the document blob store.
    pub(crate) fn has_blob_bytes(&self, source_id: &str) -> bool {
        !source_id.is_empty()
            && self
                .state
                .blobs
                .get(source_id)
                .is_some_and(|bytes| !bytes.is_empty())
    }

    /// Whether a block referencing `source_id` can deliver a download right now.
    pub(crate) fn can_download_blob(&self, source_id: &str) -> bool {
        self.images.can_deliver_downloads() && self.has_blob_bytes(source_id)
    }

    /// Download the bytes of an `affine:image` or `affine:attachment` block through the single
    /// host/Web download channel. Checks channel availability before copying blob bytes and shows
    /// confirmation after the host saves the file or the browser starts the download.
    pub(crate) fn download_media_block(&mut self, block_id: &str, cx: &mut Context<Self>) -> bool {
        if !self.images.can_deliver_downloads() {
            return false;
        }
        let Some((source_id, raw_name, mime_opt, is_image)) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(block_id))
            .and_then(|n| match &n.content {
                BlockContent::Image {
                    source_id, caption, ..
                } if !source_id.is_empty() => {
                    Some((source_id.clone(), caption.trim().to_string(), None, true))
                }
                BlockContent::Attachment {
                    source_id,
                    name,
                    mime_type,
                    ..
                } if !source_id.is_empty() => Some((
                    source_id.clone(),
                    name.trim().to_string(),
                    (!mime_type.trim().is_empty()).then(|| mime_type.trim().to_string()),
                    false,
                )),
                _ => None,
            })
        else {
            return false;
        };
        let Some(bytes) = self
            .state
            .blobs
            .get(&source_id)
            .filter(|b| !b.is_empty())
            .map(|b| b.as_slice().to_vec())
        else {
            return false;
        };
        let (ext, inferred_mime) = image_ext_and_mime(&bytes);
        let mime_type = mime_opt.unwrap_or_else(|| inferred_mime.to_string());
        let clean = raw_name.replace(['/', '\\'], "_");
        let filename = if is_image {
            if clean.is_empty() {
                format!("image.{ext}")
            } else if clean
                .rsplit_once('.')
                .is_some_and(|(_, existing)| existing.eq_ignore_ascii_case(ext))
            {
                clean
            } else {
                format!("{clean}.{ext}")
            }
        } else if clean.is_empty() {
            format!("{source_id}.{ext}")
        } else {
            clean
        };
        let blob = DownloadedBlob {
            source_id,
            filename,
            mime_type,
            bytes,
        };
        let toast = if is_image {
            Key::EditorDownloadToastImage
        } else {
            Key::EditorDownloadToastFile
        };
        let origin = self.download_origin();
        if let Some(save) = self.images.download_sink.as_mut() {
            let saved = save(blob, origin, cx);
            cx.spawn(async move |view, cx| {
                if saved.await {
                    let _ = view.update(cx, |view, cx| {
                        if view.download_origin() == origin {
                            view.show_timed_context_toast(toast.t(view.locale), cx);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        } else if web_download(&blob) {
            self.show_timed_context_toast(toast.t(self.locale), cx);
            cx.notify();
        } else {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use image::{Frame, RgbaImage};
    use ui::{
        AppContext as _, Application, HeadlessPlatform, RenderImage, WindowBounds, WindowHandle,
        WindowOptions, bounds, point, px, size,
    };

    use super::*;
    use crate::{DocState, PlaygroundOptions, PlaygroundView, theme::register_bundled_fonts};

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
}
