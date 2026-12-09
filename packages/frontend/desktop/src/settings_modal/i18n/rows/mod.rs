//! Localized copy of the editor page rows and of the storage and devices sections of the
//! account page.
//!
//! A template marks each value that the page puts in with `{used}`, `{date}`, `{device}`, or
//! `{reason}`.

pub(super) mod cjk;
pub(super) mod european;

use crate::i18n::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    /// Localized strings of the editor page rows and the account storage and devices sections for
    /// one display language.
    #[derive(Clone, Copy)]
    pub(crate) struct RowStrings {
        pub journal: str,
        pub font_sans: str,
        pub font_serif: str,
        pub font_mono: str,
        pub auto_title: str,
        pub auto_title_desc: str,
        pub date_format: str,
        pub date_format_desc: str,
        pub line_numbers: str,
        pub line_numbers_desc: str,
        pub doc_info: str,
        pub doc_info_desc: str,
        pub bi_links: str,
        pub bi_links_desc: str,
        pub images_section: str,
        pub image_antialiasing: str,
        pub image_antialiasing_desc: str,
        pub links_section: str,
        pub open_in_app: str,
        pub open_in_app_hint: str,
        pub open_in_app_always_ask: str,
        pub open_in_app_open_in_web: str,
        pub open_in_app_open_in_desktop_app: str,

        pub storage: str,
        pub quota_loading: str,
        pub quota_failed: str,
        pub cloud_storage: str,
        pub used: str,
        pub quota_unavailable: str,
        pub devices: str,
        pub devices_loading: str,
        pub devices_failed: str,
        pub no_devices: str,
        pub unknown_device: str,
        pub current: str,
        pub sign_out: str,
        pub sign_out_all: str,
        pub last_used: str,
        pub active_session: str,
        pub expires: str,
        pub sign_out_title: str,
        pub sign_out_this_device: str,
        pub sign_out_other_device: str,
        pub sign_out_all_title: str,
        pub sign_out_all_confirm: str,
    }
}

pub(crate) const EN: RowStrings = RowStrings {
    journal: "Journal",
    font_sans: "Sans",
    font_serif: "Serif",
    font_mono: "Mono",
    auto_title: "Auto-title new docs with current date",
    auto_title_desc: "Automatically title blank new docs with today's date.",
    date_format: "New doc date format",
    date_format_desc: "Choose the date format used for automatic new doc titles.",
    line_numbers: "Show line numbers in code blocks",
    line_numbers_desc: "Show line numbers in all code blocks by default.",
    doc_info: "Display doc info",
    doc_info_desc: "Display document information on the doc.",
    bi_links: "Display bi-directional links",
    bi_links_desc: "Display bi-directional links on the doc.",
    images_section: "Images",
    image_antialiasing: "Smooth image rendering",
    image_antialiasing_desc: "When disabled, images are rendered using nearest-neighbor scaling for crisp pixels.",
    links_section: "Links",
    open_in_app: "Open AFFiNE links",
    open_in_app_hint: "You can choose to open the link in the desktop app or directly in the browser.",
    open_in_app_always_ask: "Ask me each time",
    open_in_app_open_in_web: "Open links in browser",
    open_in_app_open_in_desktop_app: "Open links in desktop app",

    storage: "Storage",
    quota_loading: "Loading storage usage…",
    quota_failed: "Could not load storage quota: {reason}",
    cloud_storage: "Cloud storage",
    used: "{used} used",
    quota_unavailable: "Storage quota unavailable.",
    devices: "Devices",
    devices_loading: "Loading active devices…",
    devices_failed: "Could not load devices: {reason}",
    no_devices: "No active device sessions.",
    unknown_device: "Unknown device",
    current: "Current",
    sign_out: "Sign out",
    sign_out_all: "Sign out all devices",
    last_used: "Last used {time}",
    active_session: "Active session",
    expires: "Expires {date} UTC",
    sign_out_title: "Sign out device?",
    sign_out_this_device: "Sign out from this device ({device})? Any synced workspace credentials will be removed.",
    sign_out_other_device: "Sign out {device}? This session will lose access immediately.",
    sign_out_all_title: "Sign out all devices?",
    sign_out_all_confirm: "Sign out every device?",
};

/// Return the copy table of `locale`, falling back to English.
pub(super) fn strings(locale: Locale) -> &'static RowStrings {
    static TABLES: LocaleCache<RowStrings> = LocaleCache::new();
    TABLES.get(locale, &EN, pool, RowStrings::decode)
}

fn pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::ZhHans => cjk::ZH_HANS,
        Locale::ZhHant => cjk::ZH_HANT,
        Locale::Ja => cjk::JA,
        Locale::Ko => cjk::KO,
        Locale::Fr => european::FR,
        Locale::De => european::DE,
        Locale::Es => european::ES,
        Locale::PtBr => european::PT_BR,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            RowStrings::named_texts,
            pool,
            RowStrings::decode,
            strings,
            &[],
        );
    }
}
