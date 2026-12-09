//! Compact text pools of a generated catalog and their lookup.
//!
//! A catalog keeps one pool for each [`Locale`]: the texts that the locale translates, in key
//! order, each followed by a NUL byte, and a bit set that tells which keys the locale
//! translates. A key that a locale does not translate takes the text of the next locale in
//! [`Locale::fallback_chain`]. Texts can be empty, so the bit set and not an empty text marks
//! a missing translation.
//!
//! A pool is bundled in the binary, or loaded at run time from its file form
//! ([`Catalog::install_pool`]). A catalog for the Web bundles `en` only, and the host loads the
//! pools of the active locale. A lookup in a locale whose chain has a pool that is not loaded
//! gives the `en` text.
//!
//! The first lookup in a locale with all pools of its chain splits them once into a table that
//! borrows the texts. Each later lookup reads one table entry and allocates nothing.

mod pool_file;

use std::sync::OnceLock;

pub use pool_file::{PoolError, encode_pool};

use crate::{Locale, Plural};

/// The texts of one locale in a catalog.
pub struct Pool {
    text: &'static str,
    present: &'static [u8],
    bundled: bool,
}

impl Pool {
    /// Make a bundled pool from NUL-terminated `text` and the bit set `present` (bit `i % 8` of
    /// byte `i / 8` is set when the pool holds the text of key `i`).
    pub const fn new(text: &'static str, present: &'static [u8]) -> Self {
        Self {
            text,
            present,
            bundled: true,
        }
    }

    /// A pool that the host loads at run time with [`Catalog::install_pool`].
    pub const fn remote() -> Self {
        Self {
            text: "",
            present: &[],
            bundled: false,
        }
    }
}

/// The texts and the bit set of one available pool.
#[derive(Clone, Copy)]
struct Parts {
    text: &'static str,
    present: &'static [u8],
}

impl Parts {
    fn has(self, index: usize) -> bool {
        self.present
            .get(index / 8)
            .is_some_and(|byte| byte & (1 << (index % 8)) != 0)
    }
}

/// Keys of the plural categories of one plural text, in [`Plural::ALL`] order.
///
/// Every plural text has an `Other` key.
pub struct PluralSlots {
    slots: [Option<u16>; 6],
    other: u16,
}

impl PluralSlots {
    pub const fn new(slots: [Option<u16>; 5], other: u16) -> Self {
        let [zero, one, two, few, many] = slots;
        Self {
            slots: [zero, one, two, few, many, Some(other)],
            other,
        }
    }

    fn get(&self, plural: Plural) -> Option<usize> {
        let index = match plural {
            Plural::Zero => 0,
            Plural::One => 1,
            Plural::Two => 2,
            Plural::Few => 3,
            Plural::Many => 4,
            Plural::Other => 5,
        };
        self.slots[index].map(usize::from)
    }
}

/// The texts of all keys of one catalog in all locales.
pub struct Catalog {
    len: usize,
    id: u64,
    pools: [Pool; Locale::COUNT],
    loaded: [OnceLock<(Box<str>, Box<[u8]>)>; Locale::COUNT],
    tables: [OnceLock<Box<[&'static str]>>; Locale::COUNT],
}

impl Catalog {
    /// Make a catalog of `len` keys from one pool for each locale in [`Locale`] order. `id`
    /// names the key list, so that a pool file of another key list does not load.
    pub const fn new(len: usize, id: u64, pools: [Pool; Locale::COUNT]) -> Self {
        Self {
            len,
            id,
            pools,
            loaded: [const { OnceLock::new() }; Locale::COUNT],
            tables: [const { OnceLock::new() }; Locale::COUNT],
        }
    }

    /// Text of key `index` in `locale`, or in the first locale of its fallback chain that
    /// translates the key.
    pub fn text(&'static self, locale: Locale, index: usize) -> &'static str {
        self.table(locale).get(index).copied().unwrap_or("")
    }

    /// Text of the plural category of `n` in `locale`.
    ///
    /// A locale that does not translate the category of `n` gives its own `Other` text. A
    /// locale that does not translate `Other` either passes to the next locale of its chain.
    pub fn plural(&'static self, locale: Locale, n: u64, slots: &PluralSlots) -> &'static str {
        let locale = if self.ready(locale) {
            locale
        } else {
            Locale::En
        };
        let other = usize::from(slots.other);
        for &candidate in locale.fallback_chain() {
            let Some(parts) = self.parts(candidate) else {
                continue;
            };
            let own = slots
                .get(candidate.plural(n))
                .filter(|&index| parts.has(index))
                .or_else(|| parts.has(other).then_some(other));
            if let Some(index) = own {
                return self.text(candidate, index);
            }
        }
        self.text(Locale::En, other)
    }

    /// Return `true` when `locale` translates key `index` itself.
    pub fn translates(&'static self, locale: Locale, index: usize) -> bool {
        self.parts(locale).is_some_and(|parts| parts.has(index))
    }

    /// Locales of the fallback chain of `locale` whose pools the host must still load.
    pub fn missing_pools(&'static self, locale: Locale) -> impl Iterator<Item = Locale> {
        locale
            .fallback_chain()
            .iter()
            .copied()
            .filter(|&candidate| self.parts(candidate).is_none())
    }

    /// Load the pool file `bytes` as the pool of `locale`.
    ///
    /// A bundled or already loaded pool keeps its texts, and the call does nothing.
    pub fn install_pool(&'static self, locale: Locale, bytes: &[u8]) -> Result<(), PoolError> {
        if self.parts(locale).is_some() {
            return Ok(());
        }
        let pool = pool_file::decode_pool(bytes, self.id, self.len)?;
        let _ = self.loaded[locale as usize].set(pool);
        Ok(())
    }

    fn parts(&'static self, locale: Locale) -> Option<Parts> {
        let pool = &self.pools[locale as usize];
        if pool.bundled {
            return Some(Parts {
                text: pool.text,
                present: pool.present,
            });
        }
        self.loaded[locale as usize]
            .get()
            .map(|(text, present)| Parts { text, present })
    }

    /// Return `true` when every pool of the chain of `locale` is available.
    fn ready(&'static self, locale: Locale) -> bool {
        locale
            .fallback_chain()
            .iter()
            .all(|&candidate| self.parts(candidate).is_some())
    }

    fn table(&'static self, locale: Locale) -> &'static [&'static str] {
        // A table is kept only once its chain is complete, so a pool that loads later is
        // never hidden behind an `en` table.
        let locale = if self.ready(locale) {
            locale
        } else {
            Locale::En
        };
        self.tables[locale as usize].get_or_init(|| self.decode(locale))
    }

    fn decode(&'static self, locale: Locale) -> Box<[&'static str]> {
        let mut table = vec![""; self.len];
        for parts in locale
            .fallback_chain()
            .iter()
            .rev()
            .filter_map(|&source| self.parts(source))
        {
            let mut texts = parts.text.split_terminator('\0');
            for (index, slot) in table.iter_mut().enumerate() {
                if parts.has(index) {
                    *slot = texts.next().unwrap_or("");
                }
            }
        }
        table.into_boxed_slice()
    }
}

#[cfg(test)]
mod tests;
