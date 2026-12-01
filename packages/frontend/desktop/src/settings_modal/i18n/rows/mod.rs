//! Localized copy of the editor page rows and of the storage and devices sections of the
//! account page.
//!
//! A template marks each value that the page puts in with `{used}`, `{date}`, `{device}`, or
//! `{reason}`.

pub(super) mod cjk;
pub(super) mod european;

/// Localized strings of the editor page rows and the account storage and devices sections for
/// one display language.
#[derive(Clone, Copy)]
pub(crate) struct RowStrings {
    pub journal: &'static str,
    pub font_sans: &'static str,
    pub font_serif: &'static str,
    pub font_mono: &'static str,
    pub auto_title: &'static str,
    pub auto_title_desc: &'static str,
    pub date_format: &'static str,
    pub date_format_desc: &'static str,
    pub line_numbers: &'static str,
    pub line_numbers_desc: &'static str,
    pub doc_info: &'static str,
    pub doc_info_desc: &'static str,
    pub bi_links: &'static str,
    pub bi_links_desc: &'static str,

    pub storage: &'static str,
    pub quota_loading: &'static str,
    pub quota_failed: &'static str,
    pub cloud_storage: &'static str,
    pub used: &'static str,
    pub quota_unavailable: &'static str,
    pub devices: &'static str,
    pub devices_loading: &'static str,
    pub devices_failed: &'static str,
    pub no_devices: &'static str,
    pub unknown_device: &'static str,
    pub current: &'static str,
    pub sign_out: &'static str,
    pub active_session: &'static str,
    pub expires: &'static str,
    pub sign_out_title: &'static str,
    pub sign_out_this_device: &'static str,
    pub sign_out_other_device: &'static str,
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
    active_session: "Active session",
    expires: "Expires {date} UTC",
    sign_out_title: "Sign out device?",
    sign_out_this_device: "Sign out from this device ({device})? Any synced workspace credentials will be removed.",
    sign_out_other_device: "Sign out {device}? This session will lose access immediately.",
};
