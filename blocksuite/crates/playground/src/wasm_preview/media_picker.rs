//! WebAssembly host media-picker callbacks and DOM `#embed-layer` iframe bridge.

use std::{cell::RefCell, collections::HashMap};

use blocksuite_editor::i18n::Key;
use ui::WeakEntity;
use wasm_bindgen::prelude::*;

use crate::PlaygroundView;

type MediaTarget = (WeakEntity<PlaygroundView>, ui::AsyncApp);

std::thread_local! {
    #[cfg(feature = "standalone-web")]
    static STANDALONE_PDF_TARGET: RefCell<Option<MediaTarget>> = const { RefCell::new(None) };
    static PENDING_MEDIA_TARGETS: RefCell<HashMap<u64, MediaTarget>> = RefCell::new(HashMap::new());
}

/// Sets the standalone page that accepts PDF imports without a picker request.
#[cfg(feature = "standalone-web")]
pub(crate) fn set_standalone_pdf_target(view: WeakEntity<PlaygroundView>, cx: &ui::App) {
    STANDALONE_PDF_TARGET.with(|slot| *slot.borrow_mut() = Some((view, cx.to_async())));
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = pickImages, catch)]
    fn js_pick_images(request_id: f64) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = pickAttachments, catch)]
    fn js_pick_attachments(request_id: f64) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = reconcileHtmlEmbeds, catch)]
    fn js_reconcile_html_embeds(entries_json: &str) -> Result<(), JsValue>;
}

/// Active HTML embed/preview descriptor reconciled against DOM `#embed-layer` every frame.
#[derive(serde::Serialize)]
pub(crate) struct HtmlEmbedMount {
    pub id: String,
    pub html: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub visible: bool,
}

/// Opens the browser `<input type="file" accept="image/*">` picker via `preview-workers.js`,
/// binding async delivery to `(request_id, view)`.
pub(crate) fn request_host_image_picker(
    view: WeakEntity<PlaygroundView>,
    app: ui::AsyncApp,
    request_id: u64,
) {
    PENDING_MEDIA_TARGETS.with(|slot| {
        slot.borrow_mut().insert(request_id, (view, app));
    });
    if js_pick_images(request_id as f64).is_err() {
        PENDING_MEDIA_TARGETS.with(|slot| {
            slot.borrow_mut().remove(&request_id);
        });
    }
}

/// Opens the browser `<input type="file">` attachment picker via `preview-workers.js`,
/// binding async delivery to `(request_id, view)`.
pub(crate) fn request_host_attachment_picker(
    view: WeakEntity<PlaygroundView>,
    app: ui::AsyncApp,
    request_id: u64,
) {
    PENDING_MEDIA_TARGETS.with(|slot| {
        slot.borrow_mut().insert(request_id, (view, app));
    });
    if js_pick_attachments(request_id as f64).is_err() {
        PENDING_MEDIA_TARGETS.with(|slot| {
            slot.borrow_mut().remove(&request_id);
        });
    }
}

/// Reconciles active sandboxed HTML embed iframes in `#embed-layer` (mounts new, updates
/// coordinates/HTML, hides offscreen, and unmounts + revokes removed entries).
pub(crate) fn reconcile_html_embeds(entries: &[HtmlEmbedMount]) {
    if let Ok(json) = serde_json::to_string(entries) {
        let _ = js_reconcile_html_embeds(&json);
    }
}

/// HTML embed reconciliation applies each pane's shield in the same frame.
pub(crate) fn sync_embed_shield(_shielded: bool) {}

fn with_media_target(
    request_id: Option<u64>,
    f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) + 'static,
) {
    let target = if let Some(req_id) = request_id {
        PENDING_MEDIA_TARGETS.with(|slot| slot.borrow().get(&req_id).cloned())
    } else {
        #[cfg(feature = "standalone-web")]
        {
            STANDALONE_PDF_TARGET.with(|slot| slot.borrow().clone())
        }
        #[cfg(not(feature = "standalone-web"))]
        {
            None
        }
    };
    let Some((weak, app)) = target else {
        return;
    };
    let _ = app.update(|cx| {
        let Some(entity) = weak.upgrade() else {
            return;
        };
        let mut callback = Some(f);
        for window in cx.windows() {
            if callback.is_none() {
                break;
            }
            let _ = window.update(cx, |_, win, cx| {
                if let Some(cb) = callback.take() {
                    entity.update(cx, |view, cx| cb(view, win, cx));
                }
            });
        }
    });
}

/// Request-bound callback invoked by `preview-workers.js` for `<input type="file" accept="image/*">`.
#[wasm_bindgen]
pub fn deliver_picked_image_for(request_id: f64, bytes: &[u8]) {
    let req_id = request_id as u64;
    if req_id == 0 || bytes.is_empty() {
        return;
    }
    let payload = bytes.to_vec();
    with_media_target(Some(req_id), move |view, win, cx| {
        let _ = view.insert_picked_image_for_request(Some(req_id), false, &payload, "", win, cx);
    });
}

/// Request-bound callback invoked by `preview-workers.js` for `<input type="file">` attachments.
#[wasm_bindgen]
pub fn deliver_picked_attachment_for(
    request_id: f64,
    bytes: &[u8],
    name: String,
    mime_type: String,
) {
    let req_id = request_id as u64;
    if req_id == 0 || bytes.is_empty() {
        return;
    }
    let payload = bytes.to_vec();
    with_media_target(Some(req_id), move |view, win, cx| {
        let _ = view.insert_picked_attachment_for_request(
            Some(req_id),
            false,
            &payload,
            &name,
            &mime_type,
            win,
            cx,
        );
    });
}

/// Surface a size-limit toast without allocating a full `ArrayBuffer` when a picked file exceeds limits.
#[wasm_bindgen]
pub fn report_oversized_picked_media(request_id: f64, is_attachment: bool) {
    let req_id = request_id as u64;
    if req_id == 0 {
        return;
    }
    let target = PENDING_MEDIA_TARGETS.with(|slot| slot.borrow().get(&req_id).cloned());
    if let Some((weak, app)) = target {
        let _ = app.update(|cx| {
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |view, cx| {
                    if view.is_media_pick_request_valid(req_id) {
                        let msg = if is_attachment {
                            Key::EditorMediaPickerAttachmentTooLarge
                        } else {
                            Key::EditorMediaPickerImageTooLarge
                        };
                        view.show_timed_context_toast(msg.t(view.locale), cx);
                    }
                });
            }
        });
    }
}

/// Complete or cancel a specific `request_id` without disturbing newer in-flight picker requests.
#[wasm_bindgen]
pub fn finish_picked_media(request_id: f64) {
    let req_id = request_id as u64;
    let removed = PENDING_MEDIA_TARGETS.with(|slot| slot.borrow_mut().remove(&req_id));
    if let Some((weak, app)) = removed {
        let _ = app.update(|cx| {
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |view, _| view.finish_media_pick(req_id));
            }
        });
    }
}

/// Callback invoked by the Web host to insert an embedded PDF attachment block into the active view.
#[cfg(feature = "standalone-web")]
#[wasm_bindgen]
pub fn deliver_picked_pdf(bytes: &[u8], name: String) {
    if bytes.is_empty() {
        return;
    }
    let payload = bytes.to_vec();
    with_media_target(None, move |view, win, cx| {
        let _ = view.insert_picked_attachment_for_request(
            None,
            true,
            &payload,
            &name,
            "application/pdf",
            win,
            cx,
        );
    });
}
