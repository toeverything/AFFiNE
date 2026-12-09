//! The text pools of the interface languages on Web Desktop.
//!
//! The Web build bundles the `en` texts only. `hosts/web/src/i18n-pools.js` loads the pool
//! files of the other languages: before the mount for the stored language, and when the user
//! picks another language (`request_language_pools`). The shell renders the `en` texts until
//! the pools of a language are loaded, and renders again when they are.

use std::cell::RefCell;

use ui_i18n::Locale;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen]
extern "C" {
    /// Installed by `hosts/web/desktop/start.js`. It loads the missing pools of `code` and then
    /// calls [`refresh_web_desktop_language`].
    #[wasm_bindgen(js_namespace = globalThis, js_name = __affineLoadLanguagePools, catch)]
    fn load_language_pools(code: &str) -> Result<(), wasm_bindgen::JsValue>;
}

thread_local! {
    static REFRESH: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Keep the callback for [`refresh_web_desktop_language`].
pub(crate) fn keep_refresh(refresh: impl Fn() + 'static) {
    REFRESH.with(|slot| *slot.borrow_mut() = Some(Box::new(refresh)));
}

/// Ask the host to load the pools that `locale` does not have yet.
pub(crate) fn request_language_pools(locale: Locale) {
    if affine_i18n::missing_pools(locale).next().is_some() {
        // A host without the loader keeps the `en` texts.
        let _ = load_language_pools(locale.code());
    }
}

/// Canonical tags of the languages whose pools the language tag `tag` still needs.
#[wasm_bindgen]
pub fn web_desktop_missing_language_pools(tag: &str) -> Vec<String> {
    affine_i18n::missing_pools(Locale::parse(tag))
        .map(|locale| locale.code().to_owned())
        .collect()
}

/// Load the pool file `bytes` for the language `code`. Return `false` for an unknown language
/// or a pool file that the catalog refuses.
#[wasm_bindgen]
pub fn install_web_desktop_language_pool(code: &str, bytes: &[u8]) -> bool {
    Locale::from_code(code).is_some_and(|locale| affine_i18n::install_pool(locale, bytes).is_ok())
}

/// Render the shell again after the host loaded the pools of a language.
#[wasm_bindgen]
pub fn refresh_web_desktop_language() {
    REFRESH.with(|slot| {
        if let Some(refresh) = &*slot.borrow() {
            refresh();
        }
    });
}
