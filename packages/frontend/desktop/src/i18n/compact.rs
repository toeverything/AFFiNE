//! Locale tables that keep each translation as one NUL-terminated string pool.
//!
//! `compact_strings!` declares a table type whose fields are texts or fixed arrays of texts.
//! English stays a plain `static` or `const` value of that type. Each other locale keeps one
//! `&'static str` that `compact_pool!` makes at compile time: each text of the table in field
//! order, and a NUL byte after each text. A table of `N` texts thus costs one `&str` for each
//! locale and not `N` of them.
//!
//! The first read of a locale splits its pool once into a table value. [`LocaleCache`] keeps
//! that value for the life of the process. The split borrows the texts from the pool and copies
//! no text.

use std::sync::OnceLock;

use super::Locale;

/// Number of [`Locale`] variants.
const LOCALE_COUNT: usize = Locale::Ur as usize + 1;

/// Decoded tables of one table type, one slot for each [`Locale`].
pub(crate) struct LocaleCache<T>([OnceLock<T>; LOCALE_COUNT]);

impl<T> LocaleCache<T> {
    pub(crate) const fn new() -> Self {
        Self([const { OnceLock::new() }; LOCALE_COUNT])
    }

    /// Return `en` when `pool` gives no pool for `locale`. Otherwise return the table that
    /// `decode` makes from the pool of `locale` on the first read.
    pub(crate) fn get(
        &'static self,
        locale: Locale,
        en: &'static T,
        pool: impl FnOnce(Locale) -> Option<&'static str>,
        decode: impl FnOnce(&'static str) -> T,
    ) -> &'static T {
        match pool(locale) {
            Some(pool) => self.0[locale as usize].get_or_init(|| decode(pool)),
            None => en,
        }
    }
}

/// Declare a locale table type for `compact_pool!` and [`LocaleCache`].
///
/// Write a text field as `name: str` and an array of texts as `name: [str; N]`. An optional
/// `refs { .. }` block before the texts holds references to other tables, which `decode`
/// takes as arguments after the pool.
macro_rules! compact_strings {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $($(#[$fmeta:meta])* $fvis:vis $field:ident: str),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $($(#[$fmeta])* $fvis $field: &'static str,)*
        }

        impl $name {
            compact_strings!(@common $($field: str),*);

            /// Make a table from the texts of `pool`.
            pub(crate) fn decode(pool: &'static str) -> Self {
                let mut texts = [""; Self::TEXT_COUNT];
                for (slot, text) in texts.iter_mut().zip(pool.split_terminator('\0')) {
                    *slot = text;
                }
                let [$($field),*] = texts;
                Self { $($field),* }
            }
        }
    };
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            refs { $($(#[$rmeta:meta])* $rvis:vis $rfield:ident: $rty:ty),* $(,)? }
            $($(#[$fmeta:meta])* $fvis:vis $field:ident: $kind:tt),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $($(#[$rmeta])* $rvis $rfield: $rty,)*
            $($(#[$fmeta])* $fvis $field: compact_strings!(@type $kind),)*
        }

        impl $name {
            compact_strings!(@common $($field: $kind),*);

            /// Make a table from the texts of `pool` and the given nested tables.
            pub(crate) fn decode(pool: &'static str $(, $rfield: $rty)*) -> Self {
                let mut texts = pool.split_terminator('\0');
                let mut next = move || texts.next().unwrap_or("");
                Self {
                    $($rfield,)*
                    $($field: compact_strings!(@take next $kind),)*
                }
            }
        }
    };
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $($(#[$fmeta:meta])* $fvis:vis $field:ident: $kind:tt),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $($(#[$fmeta])* $fvis $field: compact_strings!(@type $kind),)*
        }

        impl $name {
            compact_strings!(@common $($field: $kind),*);

            /// Make a table from the texts of `pool`.
            pub(crate) fn decode(pool: &'static str) -> Self {
                let mut texts = pool.split_terminator('\0');
                let mut next = move || texts.next().unwrap_or("");
                Self {
                    $($field: compact_strings!(@take next $kind),)*
                }
            }
        }
    };
    (@common $($field:ident: $kind:tt),*) => {
        /// Names of the text fields in pool order.
        const TEXT_FIELDS: &[&str] = &[$(stringify!($field)),*];
        /// Number of texts in one pool.
        pub(crate) const TEXT_COUNT: usize = 0 $(+ compact_strings!(@count $kind))*;

        /// Stop the build when `pool` does not hold one text for each text of the table, or
        /// when `fields` does not name the text fields in their declared order.
        pub(crate) const fn check_pool(fields: &[&str], pool: &str) {
            assert!(
                fields.len() == Self::TEXT_FIELDS.len(),
                "pool field count differs from the table"
            );
            let mut field = 0;
            while field < fields.len() {
                let (a, b) = (fields[field].as_bytes(), Self::TEXT_FIELDS[field].as_bytes());
                assert!(a.len() == b.len(), "pool field order differs from the table");
                let mut byte = 0;
                while byte < a.len() {
                    assert!(a[byte] == b[byte], "pool field order differs from the table");
                    byte += 1;
                }
                field += 1;
            }
            let (bytes, mut ends, mut byte) = (pool.as_bytes(), 0, 0);
            while byte < bytes.len() {
                if bytes[byte] == 0 {
                    ends += 1;
                }
                byte += 1;
            }
            assert!(ends == Self::TEXT_COUNT, "pool text count differs from the table");
        }

        /// Return each text of the table with its field name, in pool order.
        #[cfg(test)]
        pub(crate) fn named_texts(&self) -> Vec<(String, &'static str)> {
            let mut texts = Vec::with_capacity(Self::TEXT_COUNT);
            $(compact_strings!(@push texts $field self.$field, $kind);)*
            texts
        }
    };
    (@type str) => { &'static str };
    (@type [str; $n:literal]) => { [&'static str; $n] };
    (@count str) => { 1 };
    (@count [str; $n:literal]) => { $n };
    (@take $next:ident str) => { $next() };
    (@take $next:ident [str; $n:literal]) => { [(); $n].map(|()| $next()) };
    (@push $texts:ident $field:ident $value:expr, str) => {
        $texts.push((stringify!($field).to_owned(), $value))
    };
    (@push $texts:ident $field:ident $value:expr, [str; $n:literal]) => {
        $texts.extend(
            $value
                .iter()
                .enumerate()
                .map(|(i, text)| (format!("{}[{i}]", stringify!($field)), *text)),
        )
    };
}

/// Make the pool of one locale of `$table` at compile time.
///
/// Write the fields as in a struct literal, without the `refs` fields of the table. Each value
/// is a string literal, a `concat!` of string literals, or an array of string literals. The
/// build stops when the fields differ from the text fields of the table or their order.
macro_rules! compact_pool {
    ($table:ident { $($field:ident: $text:tt $(! $args:tt)?),* $(,)? }) => {{
        const POOL: &str = concat!($(compact_pool!(@texts $text $(! $args)?)),*);
        const _: () = $table::check_pool(&[$(stringify!($field)),*], POOL);
        POOL
    }};
    (@texts [$($text:literal),* $(,)?]) => { concat!($($text, "\0"),*) };
    (@texts $text:literal) => { concat!($text, "\0") };
    (@texts concat ! $args:tt) => { concat!(concat! $args, "\0") };
}

pub(crate) use {compact_pool, compact_strings};

/// Each [`Locale`] with its canonical language tag.
#[cfg(test)]
pub(crate) const LOCALE_CODES: [(Locale, &str); LOCALE_COUNT] = [
    (Locale::En, "en"),
    (Locale::ZhHans, "zh-Hans"),
    (Locale::ZhHant, "zh-Hant"),
    (Locale::Ja, "ja"),
    (Locale::Ko, "ko"),
    (Locale::De, "de"),
    (Locale::Fr, "fr"),
    (Locale::Es, "es"),
    (Locale::PtBr, "pt-BR"),
    (Locale::Ru, "ru"),
    (Locale::Pl, "pl"),
    (Locale::Uk, "uk"),
    (Locale::It, "it"),
    (Locale::Ca, "ca"),
    (Locale::Da, "da"),
    (Locale::NbNo, "nb-NO"),
    (Locale::SvSe, "sv-SE"),
    (Locale::Ar, "ar"),
    (Locale::Fa, "fa"),
    (Locale::Tr, "tr"),
    (Locale::Hi, "hi"),
    (Locale::Kk, "kk"),
    (Locale::Ur, "ur"),
];

/// Return the canonical language tag of `locale`.
#[cfg(test)]
pub(crate) fn locale_code(locale: Locale) -> &'static str {
    LOCALE_CODES[locale as usize].1
}

/// Check every pool of a table type against its decoded table and against English.
///
/// `named_texts` lists the texts of a table with their field names, `pool` gives the pool of a
/// locale, and `decode` and `read` give its table. Each pool must hold one text for each text of
/// the table, decode back to the same bytes, and give a text wherever English gives one, except
/// for the `(locale, field)` pairs in `empty`.
#[cfg(test)]
pub(crate) fn assert_pools<T: 'static>(
    named_texts: fn(&T) -> Vec<(String, &'static str)>,
    pool: fn(Locale) -> Option<&'static str>,
    decode: fn(&'static str) -> T,
    read: fn(Locale) -> &'static T,
    empty: &[(Locale, &str)],
) {
    let table = std::any::type_name::<T>();
    let texts = |table: &T| {
        named_texts(table)
            .into_iter()
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
    };
    let en = named_texts(read(Locale::En));
    for (index, (locale, code)) in LOCALE_CODES.into_iter().enumerate() {
        assert_eq!(locale as usize, index, "{code}: locale order");
        assert_eq!(Locale::parse_exact(code), Some(locale), "{code}: tag");
        let named = named_texts(read(locale));
        assert_eq!(named.len(), en.len(), "{table} {code}: text count");
        assert!(
            std::ptr::eq(read(locale), read(locale)),
            "{table} {code}: cached table"
        );
        for ((field, text), (_, en)) in named.iter().zip(&en) {
            let allowed = empty.contains(&(locale, field.as_str()));
            assert!(
                en.is_empty() || !text.is_empty() || allowed,
                "{table} {code}: {field} is empty"
            );
        }
        let Some(pool) = pool(locale) else {
            assert!(
                std::ptr::eq(read(locale), read(Locale::En)),
                "{table} {code}: no pool reads English"
            );
            continue;
        };
        assert_ne!(locale, Locale::En, "{table}: English has no pool");
        assert_eq!(
            pool.split_terminator('\0').count(),
            en.len(),
            "{table} {code}: pool text count"
        );
        let decoded = texts(&decode(pool));
        let joined: String = decoded.iter().map(|text| format!("{text}\0")).collect();
        assert_eq!(joined, pool, "{table} {code}: pool round trip");
        assert_eq!(texts(read(locale)), decoded, "{table} {code}: cached texts");
    }
}

#[cfg(test)]
mod tests {
    use super::{LocaleCache, assert_pools, locale_code};
    use crate::i18n::Locale;

    compact_strings! {
        struct Texts {
            a: str,
            b: str,
            c: str,
        }
    }

    compact_strings! {
        struct Mixed {
            refs {
                texts: &'static Texts,
            }
            title: str,
            days: [str; 3],
            empty: str,
        }
    }

    static TEXTS_EN: Texts = Texts {
        a: "A",
        b: "",
        c: "C",
    };
    static MIXED_EN: Mixed = Mixed {
        texts: &TEXTS_EN,
        title: "Title",
        days: ["Mo", "Tu", "We"],
        empty: "",
    };

    fn texts_pool(locale: Locale) -> Option<&'static str> {
        match locale {
            Locale::De => Some(compact_pool!(Texts {
                a: "Ä",
                b: "",
                c: "Ç"
            })),
            Locale::Ja => Some(compact_pool!(Texts {
                a: "あ",
                b: "い",
                c: "う"
            })),
            _ => None,
        }
    }

    fn texts_for(locale: Locale) -> &'static Texts {
        static TABLES: LocaleCache<Texts> = LocaleCache::new();
        TABLES.get(locale, &TEXTS_EN, texts_pool, Texts::decode)
    }

    fn mixed_pool(locale: Locale) -> Option<&'static str> {
        (locale == Locale::De).then_some(compact_pool!(Mixed {
            title: "Titel",
            days: ["Mo", "Di", "Mi"],
            empty: "",
        }))
    }

    fn mixed_for(locale: Locale) -> &'static Mixed {
        static TABLES: LocaleCache<Mixed> = LocaleCache::new();
        TABLES.get(locale, &MIXED_EN, mixed_pool, |pool| {
            Mixed::decode(pool, texts_for(locale))
        })
    }

    #[test]
    fn pools_decode_texts_arrays_empty_texts_and_nested_tables() {
        assert_eq!(texts_pool(Locale::De), Some("Ä\0\0Ç\0"));
        assert_eq!(Texts::TEXT_COUNT, 3);
        assert_eq!(Mixed::TEXT_COUNT, 5);
        let texts = |table: &Texts| table.named_texts().into_iter().map(|(_, text)| text);
        assert!(texts(texts_for(Locale::De)).eq(["Ä", "", "Ç"]));
        assert!(texts(texts_for(Locale::Ru)).eq(["A", "", "C"]));
        let mixed = mixed_for(Locale::De).named_texts();
        let names: Vec<_> = mixed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["title", "days[0]", "days[1]", "days[2]", "empty"]);
        assert!(
            mixed
                .iter()
                .map(|(_, text)| *text)
                .eq(["Titel", "Mo", "Di", "Mi", ""])
        );
        let mixed = mixed_for(Locale::De);
        assert_eq!(mixed.texts.a, "Ä");
        assert_eq!(mixed_for(Locale::Ja).texts.a, "A");
        assert_eq!(locale_code(Locale::PtBr), "pt-BR");
        assert_pools(
            Texts::named_texts,
            texts_pool,
            Texts::decode,
            texts_for,
            &[],
        );
        assert_pools(
            Mixed::named_texts,
            mixed_pool,
            |pool| Mixed::decode(pool, &TEXTS_EN),
            mixed_for,
            &[],
        );
    }
}
