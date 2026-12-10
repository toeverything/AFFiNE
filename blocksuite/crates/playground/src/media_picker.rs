//! Host file-picker wiring, monotonic request tokens, and pre-read size guards.

use std::{
    io::Read,
    sync::atomic::{AtomicU64, Ordering},
};

use blocksuite_editor::i18n::Key;
use ui::Context;

use crate::PlaygroundView;

static NEXT_MEDIA_PICK_ID: AtomicU64 = AtomicU64::new(1);

/// Origin request token, page, and block anchor captured when an async host media picker opens.
#[derive(Clone, Debug)]
pub(crate) struct PendingMediaPick {
    pub request_id: u64,
    pub page_id: Option<String>,
    pub anchor: (String, bool),
    /// The first picked file replaces the blob of the anchor attachment instead of adding a block.
    pub replace: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PickedFileError {
    TooLarge,
    Io,
}

/// Open `path` once and reject files exceeding `max_bytes` both via `metadata` and `take(max_bytes + 1)`.
pub(crate) fn read_picked_file_bounded(
    path: &std::path::Path,
    max_bytes: u64,
) -> Result<Vec<u8>, PickedFileError> {
    let file = std::fs::File::open(path).map_err(|_| PickedFileError::Io)?;
    let meta = file.metadata().map_err(|_| PickedFileError::Io)?;
    if !meta.is_file() {
        return Err(PickedFileError::Io);
    }
    if meta.len() > max_bytes {
        return Err(PickedFileError::TooLarge);
    }
    let cap = usize::try_from(meta.len().min(max_bytes)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| PickedFileError::Io)?;
    if (bytes.len() as u64) > max_bytes {
        return Err(PickedFileError::TooLarge);
    }
    Ok(bytes)
}

fn infer_attachment_mime(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn make_platform_picker_callback(
    win: ui::WindowHandle<PlaygroundView>,
    req_cell: std::rc::Rc<std::cell::Cell<u64>>,
    app_handle: ui::AsyncApp,
    max_bytes: u64,
    is_attachment: bool,
) -> std::rc::Rc<dyn Fn()> {
    std::rc::Rc::new(move || {
        let req_id = req_cell.get();
        if req_id == 0 {
            return;
        }
        let app = app_handle.clone();
        let app2 = app_handle.clone();
        app.spawn(async move |_| {
            let rx = app2.update(|cx| {
                cx.prompt_for_paths(ui::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: None,
                })
            });
            let Ok(Ok(Some(paths))) = rx.await else {
                app2.update(|cx| {
                    let _ = win.update(cx, |view, _, _| view.finish_media_pick(req_id));
                });
                return;
            };
            for path in paths {
                let valid = app2.update(|cx| {
                    win.read_with(cx, |view, _| view.is_media_pick_request_valid(req_id))
                        .unwrap_or(false)
                });
                if !valid {
                    break;
                }
                let bg = app2.background_executor().clone();
                let p = path.clone();
                let res = bg
                    .spawn(async move { read_picked_file_bounded(&p, max_bytes) })
                    .await;
                match res {
                    Ok(bytes) => {
                        let name = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("attachment")
                            .to_string();
                        let mime_type = infer_attachment_mime(&name).to_string();
                        app2.update(|cx| {
                            let _ = win.update(cx, |view, window, cx| {
                                if is_attachment {
                                    let _ = view.insert_picked_attachment_for_request(
                                        Some(req_id),
                                        false,
                                        &bytes,
                                        &name,
                                        &mime_type,
                                        window,
                                        cx,
                                    );
                                } else {
                                    let _ = view.insert_picked_image_for_request(
                                        Some(req_id),
                                        false,
                                        &bytes,
                                        "",
                                        window,
                                        cx,
                                    );
                                }
                            });
                        });
                    }
                    Err(PickedFileError::TooLarge) => {
                        let msg = if is_attachment {
                            Key::EditorMediaPickerAttachmentTooLarge
                        } else {
                            Key::EditorMediaPickerImageTooLarge
                        };
                        app2.update(|cx| {
                            let _ = win.update(cx, |view, _, cx| {
                                if view.is_media_pick_request_valid(req_id) {
                                    view.show_timed_context_toast(msg.t(view.locale), cx);
                                }
                            });
                        });
                    }
                    Err(PickedFileError::Io) => {}
                }
            }
            app2.update(|cx| {
                let _ = win.update(cx, |view, _, _| view.finish_media_pick(req_id));
            });
        })
        .detach();
    })
}

/// Wire native desktop `PathPromptOptions` file pickers onto `win` (`native-playground` on macOS).
pub fn register_platform_file_pickers(win: ui::WindowHandle<PlaygroundView>, cx: &mut ui::App) {
    const MAX_IMG: u64 = 32 * 1024 * 1024;
    const MAX_ATT: u64 = 64 * 1024 * 1024;
    let _ = win.update(cx, |v, _, cx| {
        let req_img = v.last_media_pick_request_id.clone();
        let req_att = v.last_media_pick_request_id.clone();
        let app = cx.to_async();
        v.set_image_picker(Some(make_platform_picker_callback(
            win,
            req_img,
            app.clone(),
            MAX_IMG,
            false,
        )));
        v.set_attachment_picker(Some(make_platform_picker_callback(
            win, req_att, app, MAX_ATT, true,
        )));
    });
}

impl PlaygroundView {
    /// Recognize the file signatures accepted by the editor's image decoder.
    pub fn picked_image_mime(bytes: &[u8]) -> Option<&'static str> {
        use image::ImageFormat::{Bmp, Gif, Jpeg, Png, WebP};
        let format = image::guess_format(bytes).ok()?;
        matches!(format, Bmp | Gif | Jpeg | Png | WebP).then(|| format.to_mime_type())
    }

    /// Shares the newest picker request ID with a native host when it takes a picker request.
    pub fn media_picker_request_id(&self) -> std::rc::Rc<std::cell::Cell<u64>> {
        self.last_media_pick_request_id.clone()
    }

    /// Complete the matching request and return its existing attachment target, if any.
    pub fn complete_host_media_pick(
        &mut self,
        request_id: u64,
    ) -> blocksuite_playground_doc::DocResult<Option<String>> {
        use blocksuite_playground_doc::DocError;
        let valid = self.is_media_pick_request_valid(request_id);
        let pending = self
            .pending_media_pick
            .take_if(|pending| pending.request_id == request_id);
        match pending {
            Some(pending) if valid => Ok(pending.replace.then_some(pending.anchor.0)),
            _ => Err(DocError::InvalidState(
                "the media picker request is stale".into(),
            )),
        }
    }

    /// Update an attachment in the caller's structural transaction, preserving its identity and caption.
    pub fn write_attachment_replacement(
        page: &mut blocksuite_playground_doc::session::PageDocSession,
        block_id: &str,
        spec: blocksuite_playground_doc::schema::BlockSpec,
        now: u64,
    ) -> blocksuite_playground_doc::DocResult {
        use blocksuite_playground_doc::{DocError, read::BlockContent, schema::BlockSpec};
        use y_octo::{Any, SessionValue};

        let BlockSpec::Attachment {
            name,
            size,
            mime_type,
            source_id,
            embed: new_can_embed,
            ..
        } = spec
        else {
            return Err(DocError::InvalidState("expected an attachment".into()));
        };
        let snapshot = page.read_page_snapshot()?;
        let Some(BlockContent::Attachment { embed, .. }) =
            snapshot.block(block_id).map(|node| &node.content)
        else {
            return Err(DocError::BlockNotFound(block_id.to_owned()));
        };
        let size = i32::try_from(size).map_or(Any::Float64((size as f64).into()), Any::Integer);
        let props = [
            ("prop:name", Any::String(name)),
            ("prop:size", size),
            ("prop:type", Any::String(mime_type)),
            ("prop:sourceId", Any::String(source_id)),
            (
                "prop:embed",
                if *embed && new_can_embed {
                    Any::True
                } else {
                    Any::False
                },
            ),
        ];
        for (key, value) in props {
            page.set_block_prop(block_id, key, SessionValue::Any(value), now)?;
        }
        Ok(())
    }

    pub(crate) fn begin_media_pick(
        &mut self,
        anchor: Option<(String, bool)>,
        allow_note_fallback: bool,
    ) -> Option<u64> {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return None;
        }
        let resolved_anchor = if let Some((id, rem)) = anchor {
            self.snapshot.as_ref()?.block(&id)?;
            (id, rem)
        } else if let Some(ref sel) = self.editor.selection {
            self.snapshot.as_ref()?.block(&sel.focus.block_id)?;
            (sel.focus.block_id.clone(), false)
        } else if allow_note_fallback {
            let first = self.first_note_child_id()?;
            (first, false)
        } else {
            return None;
        };
        let request_id = NEXT_MEDIA_PICK_ID.fetch_add(1, Ordering::Relaxed);
        self.next_media_pick_id = request_id;
        self.last_media_pick_request_id.set(request_id);
        self.pending_media_pick = Some(PendingMediaPick {
            request_id,
            page_id: self.page_id.clone(),
            anchor: resolved_anchor,
            replace: false,
        });
        Some(request_id)
    }

    pub(crate) fn finish_media_pick(&mut self, request_id: u64) {
        if self
            .pending_media_pick
            .as_ref()
            .is_some_and(|p| p.request_id == request_id)
        {
            self.pending_media_pick = None;
        }
    }

    /// Triggers the host image file picker without mutating the document until a valid image is chosen.
    pub(crate) fn trigger_image_picker_from_toolbar(&mut self, cx: &mut Context<Self>) {
        self.trigger_image_picker_with_anchor(None, cx);
    }

    pub(crate) fn trigger_image_picker_with_anchor(
        &mut self,
        anchor: Option<(String, bool)>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_pick_images() {
            return;
        }
        let Some(request_id) = self.begin_media_pick(anchor, false) else {
            return;
        };
        if let Some(picker) = self.image_picker.clone() {
            picker();
            return;
        }
        #[cfg(target_family = "wasm")]
        crate::wasm_preview::request_host_image_picker(
            cx.entity().downgrade(),
            cx.to_async(),
            request_id,
        );
        #[cfg(not(target_family = "wasm"))]
        let _ = (request_id, cx);
    }

    /// Triggers the host attachment file picker without mutating the document until a file is chosen.
    pub(crate) fn trigger_attachment_picker(
        &mut self,
        anchor: Option<(String, bool)>,
        cx: &mut Context<Self>,
    ) {
        self.pick_attachment_file(anchor, false, cx);
    }

    /// Triggers the host attachment file picker for `Replace attachment`: the first picked file
    /// becomes the blob of `block_id` (BlockSuite `AttachmentBlockComponent.replace`).
    pub(crate) fn trigger_attachment_replace_picker(
        &mut self,
        block_id: String,
        cx: &mut Context<Self>,
    ) {
        self.pick_attachment_file(Some((block_id, false)), true, cx);
    }

    fn pick_attachment_file(
        &mut self,
        anchor: Option<(String, bool)>,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.can_pick_attachments() {
            return;
        }
        let Some(request_id) = self.begin_media_pick(anchor, !replace) else {
            return;
        };
        if let Some(pending) = self.pending_media_pick.as_mut() {
            pending.replace = replace;
        }
        if let Some(picker) = self.attachment_picker.clone() {
            picker();
            return;
        }
        #[cfg(target_family = "wasm")]
        crate::wasm_preview::request_host_attachment_picker(
            cx.entity().downgrade(),
            cx.to_async(),
            request_id,
        );
        #[cfg(not(target_family = "wasm"))]
        let _ = (request_id, cx);
    }

    pub(crate) fn can_pick_images(&self) -> bool {
        cfg!(target_family = "wasm") || self.image_picker.is_some()
    }

    pub(crate) fn can_pick_attachments(&self) -> bool {
        cfg!(target_family = "wasm") || self.attachment_picker.is_some()
    }

    /// Override the host file-picker callback triggered by the KeyboardToolbar `Image` button.
    pub fn set_image_picker(&mut self, picker: Option<crate::ImagePickerFn>) {
        self.image_picker = picker;
        self.sync_keyboard_toolbar_state();
    }

    /// Override the host file-picker callback triggered by the Slash `/attachment` (`/file`) command.
    pub fn set_attachment_picker(&mut self, picker: Option<crate::ImagePickerFn>) {
        self.attachment_picker = picker;
        self.sync_keyboard_toolbar_state();
    }
}
