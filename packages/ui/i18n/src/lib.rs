//! Interface languages, plural rules, text templates, and the text pools of generated catalogs.
//!
//! `scripts/generate-i18n.mjs` turns a directory of `<locale>.json` files into a `catalog.rs`
//! file. That file declares the keys of one catalog and holds its text pools. This crate holds
//! what that file calls at run time, and it depends on no other crate.

#![forbid(unsafe_code)]

mod catalog;
mod locale;
mod plural;
mod template;

pub use catalog::{Catalog, PluralSlots, Pool, PoolError, encode_pool};
pub use locale::{Locale, check_locale_order};
pub use plural::Plural;
pub use template::fill;
