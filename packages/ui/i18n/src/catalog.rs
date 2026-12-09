//! Compact text pools of a generated catalog and their lookup.
//!
//! A catalog keeps one pool for each [`Locale`]: the texts that the locale translates, in key
//! order, each followed by a NUL byte, and a bit set that tells which keys the locale
//! translates. A key that a locale does not translate takes the text of the next locale in
//! [`Locale::fallback_chain`]. Texts can be empty, so the bit set and not an empty text marks
//! a missing translation.
//!
//! The first lookup in a locale splits its pool and the pools of its fallback chain once into a
//! table that borrows the texts. Each later lookup reads one table entry and allocates nothing.

use std::sync::OnceLock;

use crate::{Locale, Plural};

/// The texts of one locale in a catalog.
pub struct Pool {
    text: &'static str,
    present: &'static [u8],
}

impl Pool {
    /// Make a pool from NUL-terminated `text` and the bit set `present` (bit `i % 8` of byte
    /// `i / 8` is set when the pool holds the text of key `i`).
    pub const fn new(text: &'static str, present: &'static [u8]) -> Self {
        Self { text, present }
    }

    fn has(&self, index: usize) -> bool {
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
    pools: [Pool; Locale::COUNT],
    tables: [OnceLock<Box<[&'static str]>>; Locale::COUNT],
}

impl Catalog {
    /// Make a catalog of `len` keys from one pool for each locale in [`Locale`] order.
    pub const fn new(len: usize, pools: [Pool; Locale::COUNT]) -> Self {
        Self {
            len,
            pools,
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
        for &candidate in locale.fallback_chain() {
            let pool = &self.pools[candidate as usize];
            let own = slots
                .get(candidate.plural(n))
                .filter(|&index| pool.has(index))
                .or_else(|| {
                    pool.has(usize::from(slots.other))
                        .then_some(usize::from(slots.other))
                });
            if let Some(index) = own {
                return self.text(candidate, index);
            }
        }
        self.text(Locale::En, usize::from(slots.other))
    }

    /// Return `true` when `locale` translates key `index` itself.
    pub fn translates(&self, locale: Locale, index: usize) -> bool {
        self.pools[locale as usize].has(index)
    }

    fn table(&'static self, locale: Locale) -> &'static [&'static str] {
        self.tables[locale as usize].get_or_init(|| self.decode(locale))
    }

    fn decode(&self, locale: Locale) -> Box<[&'static str]> {
        let mut table = vec![""; self.len];
        for &source in locale.fallback_chain().iter().rev() {
            let pool = &self.pools[source as usize];
            let mut texts = pool.text.split_terminator('\0');
            for (index, slot) in table.iter_mut().enumerate() {
                if pool.has(index) {
                    *slot = texts.next().unwrap_or("");
                }
            }
        }
        table.into_boxed_slice()
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, PluralSlots, Pool};
    use crate::Locale;

    const fn pools() -> [Pool; Locale::COUNT] {
        let mut pools = [const { Pool::new("", &[]) }; Locale::COUNT];
        // Keys: 0 greeting, 1 empty, 2 items.one, 3 items.few, 4 items.other.
        pools[Locale::En as usize] = Pool::new("Hello\0\0{n} item\0{n} items\0", &[0b1_0111]);
        pools[Locale::ZhTw as usize] = Pool::new("你好\0{n} 個項目\0", &[0b1_0001]);
        pools[Locale::ZhHk as usize] = Pool::new("", &[0]);
        pools[Locale::Ru as usize] = Pool::new("{n} предмет\0{n} предмета\0", &[0b0_1100]);
        pools[Locale::Fr as usize] = Pool::new("Bonjour\0", &[0b0_0001]);
        pools
    }

    static CATALOG: Catalog = Catalog::new(5, pools());
    const ITEMS: PluralSlots = PluralSlots::new([None, Some(2), None, Some(3), None], 4);

    #[test]
    fn text_reads_the_locale_and_then_its_fallback_chain() {
        for (locale, index, expected) in [
            (Locale::En, 0, "Hello"),
            (Locale::En, 1, ""),
            (Locale::ZhTw, 0, "你好"),
            (Locale::ZhHk, 0, "你好"),
            (Locale::ZhHk, 1, ""),
            (Locale::Fr, 0, "Bonjour"),
            (Locale::Fr, 4, "{n} items"),
            (Locale::Ja, 0, "Hello"),
            (Locale::En, 99, ""),
        ] {
            assert_eq!(CATALOG.text(locale, index), expected, "{locale:?} {index}");
        }
        assert!(CATALOG.translates(Locale::ZhTw, 0));
        assert!(!CATALOG.translates(Locale::ZhHk, 0));
    }

    #[test]
    fn plural_uses_the_category_then_other_then_the_chain() {
        for (locale, n, expected) in [
            (Locale::En, 1, "{n} item"),
            (Locale::En, 2, "{n} items"),
            (Locale::ZhHk, 1, "{n} 個項目"),
            (Locale::Ru, 1, "{n} предмет"),
            (Locale::Ru, 3, "{n} предмета"),
            (Locale::Ru, 5, "{n} items"),
            (Locale::Fr, 0, "{n} items"),
            (Locale::Fr, 2, "{n} items"),
        ] {
            assert_eq!(
                CATALOG.plural(locale, n, &ITEMS),
                expected,
                "{locale:?} {n}"
            );
        }
    }
}
