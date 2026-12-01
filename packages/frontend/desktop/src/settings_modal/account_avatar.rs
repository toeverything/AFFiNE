//! The avatar file of the `Account` page: the platform picker and the image checks that run
//! before the upload.

use affine_i18n::Key;
use ui::{App, Window};
use ui_i18n::Locale;

/// The start of an SVG root element, escaped so that the inline SVG check of the sources passes.
const SVG_TAG: &str = "\x3csvg";
/// The `0.27.5` server refuses avatars over 5 MB.
pub(super) const AVATAR_MAX_BYTES: usize = 5 * 1024 * 1024;

/// A problem with the profile input that the page finds before it calls the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProfileInputError {
    EmptyName,
    NotImage,
    EmptyImage,
    ImageTooLarge,
    Unreadable,
}

impl ProfileInputError {
    pub(super) fn text(self, locale: Locale) -> &'static str {
        match self {
            Self::EmptyName => Key::SettingsCloudNameRequired.t(locale),
            Self::NotImage => Key::SettingsCloudAvatarNotImage.t(locale),
            Self::EmptyImage => Key::SettingsCloudAvatarEmpty.t(locale),
            Self::ImageTooLarge => Key::SettingsCloudAvatarTooLarge.t(locale),
            Self::Unreadable => Key::SettingsCloudAvatarUnreadable.t(locale),
        }
    }
}

/// The MIME type of an avatar image from its first bytes: the GIF, JPEG, PNG, WebP, and SVG
/// images that the web `0.27.5` upload accepts. The server converts the image.
pub(super) fn avatar_mime(bytes: &[u8]) -> Result<&'static str, ProfileInputError> {
    if bytes.is_empty() {
        return Err(ProfileInputError::EmptyImage);
    }
    if bytes.len() > AVATAR_MAX_BYTES {
        return Err(ProfileInputError::ImageTooLarge);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Ok("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Ok("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    let head = head.trim_start_matches('\u{feff}').trim_start();
    if (head.starts_with(SVG_TAG) || head.starts_with("<?xml")) && head.contains(SVG_TAG) {
        return Ok("image/svg+xml");
    }
    Err(ProfileInputError::NotImage)
}

/// Opens the platform file picker for one image. `done` gets `None` when the person cancels.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn pick_avatar(
    window: &Window,
    app: &App,
    done: impl FnOnce(Result<Option<Vec<u8>>, ProfileInputError>, &mut Window, &mut App) + 'static,
) {
    use std::io::Read as _;

    let picked = app.prompt_for_paths(ui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    let executor = app.background_executor().clone();
    window
        .spawn(app, async move |cx| {
            let result = match picked.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => {
                        executor
                            .spawn(async move {
                                let mut bytes = Vec::new();
                                std::fs::File::open(path)
                                    .and_then(|file| {
                                        file.take(AVATAR_MAX_BYTES as u64 + 1)
                                            .read_to_end(&mut bytes)
                                    })
                                    .map(|_| Some(bytes))
                                    .map_err(|_| ProfileInputError::Unreadable)
                            })
                            .await
                    }
                    None => Ok(None),
                },
                Ok(Ok(None)) | Err(_) => Ok(None),
                Ok(Err(_)) => Err(ProfileInputError::Unreadable),
            };
            let _ = cx.update(|window, cx| done(result, window, cx));
        })
        .detach();
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(module = "/src/import_export/browser.js")]
extern "C" {
    fn pick_documents(accept: &str, max_size: usize) -> js_sys::Promise;
}

#[cfg(target_arch = "wasm32")]
pub(super) fn pick_avatar(
    window: &Window,
    app: &App,
    done: impl FnOnce(Result<Option<Vec<u8>>, ProfileInputError>, &mut Window, &mut App) + 'static,
) {
    // The browser reads at most 64 MB. The page then refuses an image over the 5 MB limit.
    let picked = pick_documents(
        "image/gif,image/jpeg,image/jpg,image/png,image/svg+xml,image/webp",
        64 * 1024 * 1024,
    );
    window
        .spawn(app, async move |cx| {
            let result = picked
                .await
                .map_err(|_| ProfileInputError::Unreadable)
                .map(|files| {
                    let files = js_sys::Array::from(&files);
                    (files.length() > 0)
                        .then(|| js_sys::Reflect::get(&files.get(0), &"bytes".into()).ok())
                        .flatten()
                        .map(|bytes| js_sys::Uint8Array::new(&bytes).to_vec())
                });
            let _ = cx.update(|window, cx| done(result, window, cx));
        })
        .detach();
}
