//! Interface texts of the AFFiNE desktop and mobile shells in every [`Locale`].
//!
//! `locales/<locale>.json` holds the texts. `catalog.rs` is generated from them by
//! `packages/ui/i18n/scripts/generate-i18n.mjs`: [`Key`] names each text without placeholders,
//! and one function for each text with placeholders fills them in.

#![forbid(unsafe_code)]

mod catalog {
    include!("../catalog.rs");

    #[cfg(test)]
    pub(super) fn translates(locale: Locale, key: Key) -> bool {
        CATALOG.translates(locale, key as usize)
    }
}

pub use catalog::*;
pub use ui_i18n::{Locale, Plural};

#[cfg(test)]
mod plurals_tests;
#[cfg(test)]
mod tests;
