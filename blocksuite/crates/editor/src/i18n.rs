//! Interface texts of the editor.
//!
//! `blocksuite/crates/editor/locales/en.json` holds the texts. `catalog.rs` at the crate root
//! is generated from it by `packages/ui/i18n/scripts/generate-i18n.mjs --source-only`:
//! [`Key`] names each text without placeholders, and one function for each text with
//! placeholders fills them in. The catalog has `en` texts only, as the editor of the Web
//! version has, so every locale shows them.

pub use ui_i18n::Locale;

mod catalog {
    include!("../catalog.rs");
}

pub use catalog::*;
