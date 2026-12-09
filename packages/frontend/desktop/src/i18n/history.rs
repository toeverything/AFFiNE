//! Zero-allocation static 23-locale tables and formatters for the document history modal.

use super::{Locale, LocaleCache, compact_strings, history_a, history_b};

compact_strings! {
    /// Static translation table for the document version history preview and restore controls.
    pub(crate) struct HistoryStrings {
        pub(crate) unnamed: str,
        pub(crate) loading: str,
        pub(crate) loading_list: str,
        pub(crate) loading_snapshot: str,
        pub(crate) empty_list: str,
        pub(crate) restore_prompt: str,
        pub(crate) confirm_restore: str,
        pub(crate) restoring: str,
    }
}

/// Return the static document history copy table for a resolved [`Locale`].
pub(crate) fn history_for(locale: Locale) -> &'static HistoryStrings {
    static TABLES: LocaleCache<HistoryStrings> = LocaleCache::new();
    TABLES.get(locale, &history_a::EN, history_pool, HistoryStrings::decode)
}

fn history_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => history_a::ZH_HANS,
        Locale::ZhHant => history_a::ZH_HANT,
        Locale::Ja => history_a::JA,
        Locale::Ko => history_a::KO,
        Locale::De => history_a::DE,
        Locale::Fr => history_a::FR,
        Locale::Es => history_a::ES,
        Locale::PtBr => history_a::PT_BR,
        Locale::Ru => history_a::RU,
        Locale::Pl => history_a::PL,
        Locale::Uk => history_a::UK,
        Locale::It => history_b::IT,
        Locale::Ca => history_b::CA,
        Locale::Da => history_b::DA,
        Locale::NbNo => history_b::NB_NO,
        Locale::SvSe => history_b::SV_SE,
        Locale::Ar => history_b::AR,
        Locale::Fa => history_b::FA,
        Locale::Tr => history_b::TR,
        Locale::Hi => history_b::HI,
        Locale::Kk => history_b::KK,
        Locale::Ur => history_b::UR,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            HistoryStrings::named_texts,
            history_pool,
            HistoryStrings::decode,
            history_for,
            &[],
        );
    }

    const ALL_LOCALES: [&str; 23] = [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
        "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
    ];

    #[test]
    fn all_23_locales_cover_history_copy() {
        let en = history_for(Locale::En);
        for code in ALL_LOCALES {
            let locale = Locale::parse_exact(code).expect("canonical locale");
            let s = history_for(locale);
            for (name, val, en_val) in [
                ("unnamed", s.unnamed, en.unnamed),
                ("loading", s.loading, en.loading),
                ("loading_list", s.loading_list, en.loading_list),
                ("loading_snapshot", s.loading_snapshot, en.loading_snapshot),
                ("empty_list", s.empty_list, en.empty_list),
                ("restore_prompt", s.restore_prompt, en.restore_prompt),
                ("confirm_restore", s.confirm_restore, en.confirm_restore),
                ("restoring", s.restoring, en.restoring),
            ] {
                assert!(!val.is_empty(), "{code}.{name} is empty");
                if code != "en" && !(name == "unnamed" && ["da", "hi"].contains(&code)) {
                    assert_ne!(val, en_val, "{code}.{name} fell back to English");
                }
            }
        }
    }
}
