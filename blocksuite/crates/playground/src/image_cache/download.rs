//! Delivery of image and attachment bytes to the host or browser as file downloads.

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::read::BlockContent;
use ui::Context;

use crate::PlaygroundView;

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
    } else if crate::overlays::is_bmp_header(bytes) {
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

impl PlaygroundView {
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
    use super::*;

    #[test]
    fn image_ext_and_mime_accepts_bmp_dib_64_and_rejects_plain_text_bm() {
        let mut bmp64 = vec![0u8; 14 + 64];
        bmp64[0..2].copy_from_slice(b"BM");
        bmp64[14..18].copy_from_slice(&64u32.to_le_bytes());
        assert_eq!(image_ext_and_mime(&bmp64), ("bmp", "image/bmp"));

        assert_eq!(
            image_ext_and_mime(b"BMplain-text-not-a-bitmap-header"),
            ("bin", "application/octet-stream")
        );
    }
}
