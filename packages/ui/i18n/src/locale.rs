//! Interface languages, their metadata, language tag parsing, and fallback chains.

/// A language of the user interface.
///
/// The declaration order is the order of the language list in the settings.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Locale {
    #[default]
    En,
    Ko,
    PtBr,
    ZhHans,
    ZhHk,
    ZhTw,
    Fr,
    Es,
    EsAr,
    EsCl,
    Pl,
    De,
    Ru,
    Ja,
    It,
    Ca,
    Da,
    Hi,
    SvSe,
    Ur,
    Ar,
    Fa,
    Uk,
    NbNo,
    Kk,
    Tr,
    Hu,
}

struct Meta {
    code: &'static str,
    name: &'static str,
    original_name: &'static str,
    rtl: bool,
    tier1: bool,
}

const fn meta(code: &'static str, name: &'static str, original_name: &'static str) -> Meta {
    Meta {
        code,
        name,
        original_name,
        rtl: false,
        tier1: false,
    }
}

const fn tier1(code: &'static str, name: &'static str, original_name: &'static str) -> Meta {
    Meta {
        tier1: true,
        ..meta(code, name, original_name)
    }
}

const fn rtl(code: &'static str, name: &'static str, original_name: &'static str) -> Meta {
    Meta {
        rtl: true,
        ..meta(code, name, original_name)
    }
}

/// Metadata in [`Locale`] order.
const META: [Meta; Locale::COUNT] = [
    tier1("en", "English", "English"),
    meta("ko", "Korean (South Korea)", "한국어(대한민국)"),
    meta("pt-BR", "Portuguese (Brazil)", "português (Brasil)"),
    tier1("zh-Hans", "Simplified Chinese", "简体中文"),
    tier1(
        "zh-HK",
        "Traditional Chinese (Hong Kong)",
        "繁體中文（香港）",
    ),
    tier1("zh-TW", "Traditional Chinese (Taiwan)", "繁體中文（台灣）"),
    tier1("fr", "French", "français"),
    meta("es", "Spanish", "español"),
    meta("es-AR", "Spanish (Argentina)", "español (Argentina)"),
    meta("es-CL", "Spanish (Chile)", "español (Chile)"),
    meta("pl", "Polish", "Polski"),
    tier1("de", "German", "Deutsch"),
    meta("ru", "Russian", "русский"),
    tier1("ja", "Japanese", "日本語"),
    meta("it", "Italian", "italiano"),
    meta("ca", "Catalan", "català"),
    meta("da", "Danish", "dansk"),
    meta("hi", "Hindi", "हिन्दी"),
    meta("sv-SE", "Swedish (Sweden)", "svenska (Sverige)"),
    rtl("ur", "Urdu", "اردو"),
    rtl("ar", "Arabic", "العربية"),
    rtl("fa", "Persian", "فارسی"),
    meta("uk", "Ukrainian", "українська"),
    meta("nb-NO", "Norwegian", "Norsk (Bokmål)"),
    meta("kk", "Kazakh", "Қазақша"),
    meta("tr", "Turkish", "Türkçe"),
    meta("hu", "Hungarian", "Magyar"),
];

/// Locales that a primary language subtag alone selects.
const PRIMARY: [(&str, Locale); 23] = [
    ("en", Locale::En),
    ("ko", Locale::Ko),
    ("pt", Locale::PtBr),
    ("fr", Locale::Fr),
    ("es", Locale::Es),
    ("pl", Locale::Pl),
    ("de", Locale::De),
    ("ru", Locale::Ru),
    ("ja", Locale::Ja),
    ("it", Locale::It),
    ("ca", Locale::Ca),
    ("da", Locale::Da),
    ("hi", Locale::Hi),
    ("sv", Locale::SvSe),
    ("ur", Locale::Ur),
    ("ar", Locale::Ar),
    ("fa", Locale::Fa),
    ("uk", Locale::Uk),
    ("nb", Locale::NbNo),
    ("no", Locale::NbNo),
    ("kk", Locale::Kk),
    ("tr", Locale::Tr),
    ("hu", Locale::Hu),
];

impl Locale {
    /// Number of locales.
    pub const COUNT: usize = Self::Hu as usize + 1;

    /// All locales in declaration order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::En,
        Self::Ko,
        Self::PtBr,
        Self::ZhHans,
        Self::ZhHk,
        Self::ZhTw,
        Self::Fr,
        Self::Es,
        Self::EsAr,
        Self::EsCl,
        Self::Pl,
        Self::De,
        Self::Ru,
        Self::Ja,
        Self::It,
        Self::Ca,
        Self::Da,
        Self::Hi,
        Self::SvSe,
        Self::Ur,
        Self::Ar,
        Self::Fa,
        Self::Uk,
        Self::NbNo,
        Self::Kk,
        Self::Tr,
        Self::Hu,
    ];

    const fn meta(self) -> &'static Meta {
        &META[self as usize]
    }

    /// Canonical BCP 47 tag, for example `zh-HK`.
    pub const fn code(self) -> &'static str {
        self.meta().code
    }

    /// English name of the language.
    pub const fn name(self) -> &'static str {
        self.meta().name
    }

    /// Name of the language in the language itself.
    pub const fn original_name(self) -> &'static str {
        self.meta().original_name
    }

    /// Return `true` when the language writes from right to left.
    pub const fn is_rtl(self) -> bool {
        self.meta().rtl
    }

    /// Return `true` when each catalog must translate every key into this locale.
    pub const fn is_tier1(self) -> bool {
        self.meta().tier1
    }

    /// Locales that supply a text in order, starting with `self` and ending with `En`.
    pub const fn fallback_chain(self) -> &'static [Self] {
        match self {
            Self::En => &[Self::En],
            Self::ZhHk => &[Self::ZhHk, Self::ZhTw, Self::En],
            Self::ZhTw => &[Self::ZhTw, Self::ZhHk, Self::En],
            Self::EsAr => &[Self::EsAr, Self::Es, Self::En],
            Self::EsCl => &[Self::EsCl, Self::Es, Self::En],
            _ => match self.chain_index() {
                Some(index) => &SINGLE_CHAINS[index],
                None => &[Self::En],
            },
        }
    }

    const fn chain_index(self) -> Option<usize> {
        let mut index = 0;
        while index < SINGLE_CHAINS.len() {
            if SINGLE_CHAINS[index][0] as usize == self as usize {
                return Some(index);
            }
            index += 1;
        }
        None
    }

    /// Find the locale whose canonical tag is `code`, ignoring ASCII case and `_` versus `-`.
    pub fn from_code(code: &str) -> Option<Self> {
        let code = code.trim();
        Self::ALL
            .into_iter()
            .find(|locale| tag_eq(code, locale.code()))
    }

    /// Read a BCP 47 language tag. An empty or unknown tag gives `En`.
    pub fn parse(tag: &str) -> Self {
        Self::parse_exact(tag).unwrap_or(Self::En)
    }

    /// Read a BCP 47 language tag. Return `None` for an empty or unknown tag.
    ///
    /// For Chinese the script comes first: `Hans` gives `ZhHans` whatever the region. Then `HK`
    /// and `MO` give `ZhHk`, and `Hant` or `TW` gives `ZhTw`. Every other Chinese tag gives
    /// `ZhHans`. Subtags after a singleton (for example `-u-`) are not read.
    pub fn parse_exact(tag: &str) -> Option<Self> {
        if let Some(locale) = Self::from_code(tag) {
            return Some(locale);
        }
        let mut subtags = tag.trim().split(['-', '_']).filter(|part| !part.is_empty());
        let primary = subtags.next()?;
        if primary.eq_ignore_ascii_case("zh") {
            let (mut hans, mut hant, mut hk, mut tw) = (false, false, false, false);
            for subtag in subtags.take_while(|subtag| subtag.len() > 1) {
                hans |= subtag.eq_ignore_ascii_case("hans");
                hant |= subtag.eq_ignore_ascii_case("hant");
                hk |= subtag.eq_ignore_ascii_case("hk") || subtag.eq_ignore_ascii_case("mo");
                tw |= subtag.eq_ignore_ascii_case("tw");
            }
            return Some(if hans && !hant {
                Self::ZhHans
            } else if hk {
                Self::ZhHk
            } else if hant || tw {
                Self::ZhTw
            } else {
                Self::ZhHans
            });
        }
        PRIMARY
            .iter()
            .find(|(code, _)| primary.eq_ignore_ascii_case(code))
            .map(|&(_, locale)| locale)
    }
}

/// Chains of the locales that fall back to `En` directly.
const SINGLE_CHAINS: [[Locale; 2]; 22] = [
    [Locale::Ko, Locale::En],
    [Locale::PtBr, Locale::En],
    [Locale::ZhHans, Locale::En],
    [Locale::Fr, Locale::En],
    [Locale::Es, Locale::En],
    [Locale::Pl, Locale::En],
    [Locale::De, Locale::En],
    [Locale::Ru, Locale::En],
    [Locale::Ja, Locale::En],
    [Locale::It, Locale::En],
    [Locale::Ca, Locale::En],
    [Locale::Da, Locale::En],
    [Locale::Hi, Locale::En],
    [Locale::SvSe, Locale::En],
    [Locale::Ur, Locale::En],
    [Locale::Ar, Locale::En],
    [Locale::Fa, Locale::En],
    [Locale::Uk, Locale::En],
    [Locale::NbNo, Locale::En],
    [Locale::Kk, Locale::En],
    [Locale::Tr, Locale::En],
    [Locale::Hu, Locale::En],
];

fn tag_eq(tag: &str, code: &str) -> bool {
    tag.len() == code.len()
        && tag.bytes().zip(code.bytes()).all(|(a, b)| {
            let a = if a == b'_' { b'-' } else { a };
            a.eq_ignore_ascii_case(&b)
        })
}

/// Stop the build when `codes` does not list the canonical tags in [`Locale`] order.
///
/// A generated catalog calls this in a `const` item, so a catalog made for another locale list
/// does not compile.
pub const fn check_locale_order(codes: &[&str]) {
    assert!(
        codes.len() == Locale::COUNT,
        "catalog locale count differs from Locale"
    );
    let mut index = 0;
    while index < codes.len() {
        let (a, b) = (
            codes[index].as_bytes(),
            Locale::ALL[index].code().as_bytes(),
        );
        assert!(
            a.len() == b.len(),
            "catalog locale order differs from Locale"
        );
        let mut byte = 0;
        while byte < a.len() {
            assert!(
                a[byte] == b[byte],
                "catalog locale order differs from Locale"
            );
            byte += 1;
        }
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::Locale;

    #[test]
    fn parse_maps_language_tags_to_locales() {
        for (tag, locale) in [
            ("en", Some(Locale::En)),
            ("en-US", Some(Locale::En)),
            ("EN_gb", Some(Locale::En)),
            ("zh", Some(Locale::ZhHans)),
            ("zh-CN", Some(Locale::ZhHans)),
            ("zh_SG", Some(Locale::ZhHans)),
            ("zh-Hans", Some(Locale::ZhHans)),
            ("zh-Hans-HK", Some(Locale::ZhHans)),
            ("zh-Hans-MO", Some(Locale::ZhHans)),
            ("zh-Hans-TW", Some(Locale::ZhHans)),
            ("zh-Hant-CN", Some(Locale::ZhTw)),
            ("zh-u-rg-twzzzz", Some(Locale::ZhHans)),
            ("zh-Hant", Some(Locale::ZhTw)),
            ("zh-Hant-TW", Some(Locale::ZhTw)),
            ("zh-TW", Some(Locale::ZhTw)),
            ("zh-HK", Some(Locale::ZhHk)),
            ("zh-Hant-HK", Some(Locale::ZhHk)),
            ("zh-MO", Some(Locale::ZhHk)),
            ("es-AR", Some(Locale::EsAr)),
            ("es-cl", Some(Locale::EsCl)),
            ("es-MX", Some(Locale::Es)),
            ("pt-PT", Some(Locale::PtBr)),
            ("sv", Some(Locale::SvSe)),
            ("no", Some(Locale::NbNo)),
            ("nb-NO", Some(Locale::NbNo)),
            ("hu-HU", Some(Locale::Hu)),
            ("ar-EG", Some(Locale::Ar)),
            (" fr ", Some(Locale::Fr)),
            ("", None),
            ("-", None),
            ("xx-YY", None),
            ("el-GR", None),
        ] {
            assert_eq!(Locale::parse_exact(tag), locale, "{tag:?}");
            assert_eq!(Locale::parse(tag), locale.unwrap_or(Locale::En), "{tag:?}");
        }
    }

    #[test]
    fn metadata_and_fallback_chains_cover_every_locale() {
        for (index, locale) in Locale::ALL.into_iter().enumerate() {
            assert_eq!(locale as usize, index);
            assert_eq!(Locale::from_code(locale.code()), Some(locale));
            assert_eq!(Locale::parse_exact(locale.code()), Some(locale));
            let chain = locale.fallback_chain();
            assert_eq!(chain.first(), Some(&locale), "{locale:?}");
            assert_eq!(chain.last(), Some(&Locale::En), "{locale:?}");
        }
        let tier1: Vec<_> = Locale::ALL.into_iter().filter(|l| l.is_tier1()).collect();
        assert_eq!(
            tier1,
            [
                Locale::En,
                Locale::ZhHans,
                Locale::ZhHk,
                Locale::ZhTw,
                Locale::Fr,
                Locale::De,
                Locale::Ja
            ]
        );
        let rtl: Vec<_> = Locale::ALL.into_iter().filter(|l| l.is_rtl()).collect();
        assert_eq!(rtl, [Locale::Ur, Locale::Ar, Locale::Fa]);
        assert_eq!(
            Locale::ZhHk.fallback_chain(),
            [Locale::ZhHk, Locale::ZhTw, Locale::En]
        );
        assert_eq!(
            Locale::ZhTw.fallback_chain(),
            [Locale::ZhTw, Locale::ZhHk, Locale::En]
        );
        assert_eq!(
            Locale::EsCl.fallback_chain(),
            [Locale::EsCl, Locale::Es, Locale::En]
        );
        assert_eq!(Locale::Hu.fallback_chain(), [Locale::Hu, Locale::En]);
    }
}
