//! CLDR cardinal plural categories of whole numbers.

use crate::Locale;

/// A CLDR plural category.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Plural {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl Plural {
    /// All categories, in the slot order of a generated plural key.
    pub const ALL: [Self; 6] = [
        Self::Zero,
        Self::One,
        Self::Two,
        Self::Few,
        Self::Many,
        Self::Other,
    ];

    /// Suffix of the key that holds this category, for example `one`.
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::One => "one",
            Self::Two => "two",
            Self::Few => "few",
            Self::Many => "many",
            Self::Other => "other",
        }
    }
}

impl Locale {
    /// Plural category of the whole number `n`, as CLDR gives it for this language.
    pub fn plural(self, n: u64) -> Plural {
        let (n10, n100) = (n % 10, n % 100);
        let million = n != 0 && n.is_multiple_of(1_000_000);
        match self {
            Self::Ja | Self::Ko | Self::ZhHans | Self::ZhHk | Self::ZhTw => Plural::Other,
            Self::Fr | Self::PtBr if n <= 1 => Plural::One,
            Self::Fr | Self::PtBr | Self::Es | Self::EsAr | Self::EsCl | Self::It | Self::Ca
                if million =>
            {
                Plural::Many
            }
            Self::Fr | Self::PtBr => Plural::Other,
            Self::Hi | Self::Fa if n <= 1 => Plural::One,
            Self::Hi | Self::Fa => Plural::Other,
            Self::Ru | Self::Uk => {
                if n10 == 1 && n100 != 11 {
                    Plural::One
                } else if (2..=4).contains(&n10) && !(12..=14).contains(&n100) {
                    Plural::Few
                } else {
                    Plural::Many
                }
            }
            Self::Pl => {
                if n == 1 {
                    Plural::One
                } else if (2..=4).contains(&n10) && !(12..=14).contains(&n100) {
                    Plural::Few
                } else {
                    Plural::Many
                }
            }
            Self::Ar => match n {
                0 => Plural::Zero,
                1 => Plural::One,
                2 => Plural::Two,
                _ if (3..=10).contains(&n100) => Plural::Few,
                _ if n100 >= 11 => Plural::Many,
                _ => Plural::Other,
            },
            _ if n == 1 => Plural::One,
            _ => Plural::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Plural::{self, Few, Many, One, Other, Two, Zero};
    use crate::Locale;

    #[test]
    fn plural_follows_cldr_rules() {
        let cases: [(Locale, &[(u64, Plural)]); 10] = [
            (Locale::En, &[(0, Other), (1, One), (2, Other), (21, Other)]),
            (Locale::De, &[(0, Other), (1, One), (1_000_000, Other)]),
            (
                Locale::Fr,
                &[(0, One), (1, One), (2, Other), (1_000_000, Many)],
            ),
            (Locale::Es, &[(1, One), (5, Other), (2_000_000, Many)]),
            (Locale::Ja, &[(0, Other), (1, Other), (2, Other)]),
            (Locale::ZhHk, &[(1, Other)]),
            (
                Locale::Ru,
                &[
                    (1, One),
                    (21, One),
                    (11, Many),
                    (3, Few),
                    (13, Many),
                    (25, Many),
                ],
            ),
            (
                Locale::Pl,
                &[(1, One), (21, Many), (22, Few), (12, Many), (5, Many)],
            ),
            (
                Locale::Ar,
                &[
                    (0, Zero),
                    (1, One),
                    (2, Two),
                    (3, Few),
                    (110, Few),
                    (11, Many),
                    (100, Other),
                ],
            ),
            (Locale::Hi, &[(0, One), (1, One), (2, Other)]),
        ];
        for (locale, expected) in cases {
            for &(n, plural) in expected {
                assert_eq!(locale.plural(n), plural, "{locale:?} {n}");
            }
        }
        assert_eq!(
            Plural::ALL.map(Plural::suffix),
            ["zero", "one", "two", "few", "many", "other"]
        );
    }
}
