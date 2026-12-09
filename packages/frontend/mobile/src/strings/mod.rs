//! Localized UI strings for `en`, `zh-Hans`, and `ar` (RTL) mobile shell views.
//! `collab` holds the copy of the collaboration sheets, `discussion` the copy of the comments
//! and notifications.

pub mod auth_settings;
mod collab;
mod discussion;
mod locales;

use affine_client::WorkspaceSyncStatus;
use ui::Direction;

pub use collab::CollabStrings;
pub use discussion::DiscussionStrings;
use locales::{AR_STRINGS, EN_STRINGS, ZH_STRINGS};

/// Supported showcase and audit locales for the mobile shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MobileLocale {
    En,
    ZhHans,
    Ar,
    /// RTL languages without a dedicated catalog (e.g. `fa`, `ur`): keep RTL layout with English copy.
    RtlFallback,
}

impl MobileLocale {
    pub const ALL: [Self; 3] = [Self::En, Self::ZhHans, Self::Ar];

    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhHans => "zh-Hans",
            Self::Ar => "ar",
            Self::RtlFallback => "fa",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::ZhHans => "简体中文",
            Self::Ar => "العربية",
            Self::RtlFallback => "English (RTL)",
        }
    }

    pub const fn direction(self) -> Direction {
        match self {
            Self::Ar | Self::RtlFallback => Direction::Rtl,
            Self::En | Self::ZhHans => Direction::Ltr,
        }
    }

    pub fn parse(code: &str) -> Self {
        let lower = code.trim().to_ascii_lowercase();
        let primary = lower.split(['-', '_']).next().unwrap_or("");
        match primary {
            "zh" => Self::ZhHans,
            "ar" => Self::Ar,
            "fa" | "ur" | "he" | "iw" => Self::RtlFallback,
            _ => Self::En,
        }
    }

    pub const fn strings(self) -> &'static MobileStrings {
        match self {
            Self::En | Self::RtlFallback => &EN_STRINGS,
            Self::ZhHans => &ZH_STRINGS,
            Self::Ar => &AR_STRINGS,
        }
    }
}

/// Static localized copy for all mobile shell routes and sheets.
#[derive(Clone, Copy, Debug)]
pub struct MobileStrings {
    /// Copy of the collaboration sheets.
    pub collab: &'static CollabStrings,
    /// Copy of the comments and notifications.
    pub discussion: &'static DiscussionStrings,
    pub tab_home: &'static str,
    pub tab_explorer: &'static str,
    pub tab_journals: &'static str,
    pub tab_search: &'static str,
    pub recent_docs: &'static str,
    pub favorites: &'static str,
    pub folders: &'static str,
    pub documents_heading: &'static str,
    pub new_doc_label: &'static str,
    pub untitled_doc: &'static str,
    pub page_title_placeholder: &'static str,
    pub page_body_placeholder: &'static str,
    pub collections: &'static str,
    pub tags: &'static str,
    pub trash: &'static str,
    pub today_journal: &'static str,
    pub open_journal: &'static str,
    pub create_journal: &'static str,
    pub no_journal_for_date: &'static str,
    pub search_placeholder: &'static str,
    pub search_no_results: &'static str,
    pub exact_match_badge: &'static str,
    pub settings_title: &'static str,
    pub back_label: &'static str,
    pub switch_workspace: &'static str,
    pub location_trail_title: &'static str,
    pub current_trail_heading: &'static str,
    pub doc_locations_heading: &'static str,
    pub use_trail_action: &'static str,
    pub backlinks_label: &'static str,
    pub backlinks_ready_zero: &'static str,
    pub backlinks_partial_suffix: &'static str,
    pub in_trash_badge: &'static str,
    pub restore_doc_label: &'static str,
    pub delete_permanently_label: &'static str,
    pub confirm_delete_title: &'static str,
    pub confirm_delete_body: &'static str,
    pub cancel_label: &'static str,
    pub export_title: &'static str,
    pub export_progress: &'static str,
    pub export_host_unavailable: &'static str,
    pub export_capture_unavailable: &'static str,
    pub export_empty: &'static str,
    pub export_canvas_empty: &'static str,
    pub export_capture_limit: &'static str,
    pub export_drag_in_progress: &'static str,
    pub export_share_failed: &'static str,
    pub doc_not_found_title: &'static str,
    pub doc_not_found_body: &'static str,
    pub toggle_on: &'static str,
    pub toggle_off: &'static str,
    pub weekday_short: [&'static str; 7],
    pub close_label: &'static str,
    pub settings_groups: [&'static str; 11],
    pub theme_light: &'static str,
    pub theme_dark: &'static str,
    pub theme_system: &'static str,
    pub about_version_label: &'static str,
    pub all_docs_heading: &'static str,
    pub sync_synced: &'static str,
    pub sync_syncing: &'static str,
    pub sync_connecting: &'static str,
    pub sync_offline: &'static str,
    pub sync_auth_required: &'static str,
    pub media_image_label: &'static str,
    pub media_attachment_label: &'static str,
    pub upload_queued: &'static str,
    pub upload_uploaded: &'static str,
    pub doc_actions_title: &'static str,
    pub add_to_favorites: &'static str,
    pub remove_from_favorites: &'static str,
    pub copy_doc_title: &'static str,
    pub duplicate_doc: &'static str,
    pub move_to_trash: &'static str,
    pub readonly_toggle_read_only: &'static str,
    pub readonly_toggle_editing: &'static str,
    pub mode_page: &'static str,
    pub mode_edgeless: &'static str,
    pub default_to_edgeless: &'static str,
    pub default_to_page: &'static str,
    pub view_toc: &'static str,
    pub toc_title: &'static str,
    pub journal_conflicts: &'static str,
    pub journal_remove_mark: &'static str,
    pub journal_duplicated: &'static str,
    pub confirm_trash_title: &'static str,
    pub confirm_trash_body: &'static str,
    pub confirm_trash_action: &'static str,
    pub empty_list_label: &'static str,
    pub empty_trash_label: &'static str,
    pub no_locations_label: &'static str,
    pub today_btn_label: &'static str,
    pub sign_in_label: &'static str,
    pub experimental_features: &'static str,
    pub edgeless_editing_name: &'static str,
    pub edgeless_editing_description: &'static str,
    pub view_info: &'static str,
    pub doc_info_created: &'static str,
    pub doc_info_updated: &'static str,
    pub outgoing_links: &'static str,
    pub today_activity: &'static str,
    pub journal_created_today: &'static str,
    pub journal_updated_today: &'static str,
    pub journal_created_empty: &'static str,
    pub journal_updated_empty: &'static str,
    pub workspace_properties: &'static str,
    pub property_empty: &'static str,
    pub property_text: &'static str,
    pub property_number: &'static str,
    pub property_checkbox: &'static str,
    pub property_date: &'static str,
    pub show_page_chrome: &'static str,
    pub storage_local: &'static str,
    pub storage_cloud: &'static str,
    pub clear_label: &'static str,
    pub journal_calendar: &'static str,
    pub prev_month: &'static str,
    pub next_month: &'static str,
    pub prev_week_label: &'static str,
    pub next_week_label: &'static str,
    // Cloud auth, multi-server, migration, and online collaborators
    pub official_cloud_name: &'static str,
    pub local_workspaces_heading: &'static str,
    pub add_self_hosted_server: &'static str,
    pub add_server_title: &'static str,
    pub server_label: &'static str,
    pub server_url_placeholder: &'static str,
    pub server_add_action: &'static str,
    pub self_hosted_web_forbidden: &'static str,
    pub server_https_required: &'static str,
    pub server_duplicate_error: &'static str,
    pub server_invalid_url_error: &'static str,
    pub server_unsupported_version_error: &'static str,
    pub sign_in_title: &'static str,
    pub oauth_heading: &'static str,
    pub email_placeholder: &'static str,
    pub password_placeholder: &'static str,
    pub verification_code_placeholder: &'static str,
    pub captcha_placeholder: &'static str,
    pub continue_with_email: &'static str,
    pub sign_in_submit: &'static str,
    pub verify_code_submit: &'static str,
    pub resend_code_action: &'static str,
    pub magic_link_sent_hint: &'static str,
    pub captcha_required_hint: &'static str,
    pub use_another_email: &'static str,
    pub invalid_email_error: &'static str,
    pub new_cloud_workspace: &'static str,
    pub enable_cloud_title: &'static str,
    pub enable_cloud_description: &'static str,
    pub enable_cloud_start: &'static str,
    pub enable_cloud_resume: &'static str,
    pub enable_cloud_cancel: &'static str,
    pub enable_cloud_conflict_hint: &'static str,
    pub enable_cloud_adopt_action: &'static str,
    pub enable_cloud_done: &'static str,
    pub account_title: &'static str,
    pub account_signed_out: &'static str,
    pub account_status_active: &'static str,
    pub account_status_reauth: &'static str,
    pub account_status_vault_locked: &'static str,
    pub vault_locked_detail: &'static str,
    pub vault_locked_short: &'static str,
    pub reauth_required_short: &'static str,
    pub session_expired_banner: &'static str,
    pub sign_in_to_resume: &'static str,
    pub sign_out_label: &'static str,
    pub confirm_sign_out_title: &'static str,
    pub sign_out_wait_sync: &'static str,
    pub sign_out_save_local: &'static str,
    pub sign_out_discard: &'static str,
    pub local_copy_suffix: &'static str,
    pub collaborators_label: &'static str,
    pub devices_heading: &'static str,
    pub device_fallback_name: &'static str,
    pub device_current_label: &'static str,
    pub device_sign_out_label: &'static str,
    pub device_sign_out_all_label: &'static str,
}

impl MobileStrings {
    pub fn journal_title(&self, locale: MobileLocale, date: &str) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("Journal {date}"),
            MobileLocale::ZhHans => format!("日记 {date}"),
            MobileLocale::Ar => format!("يومية {date}"),
        }
    }

    /// Year and month of the ISO date `date`, as `Intl.DateTimeFormat` writes them with
    /// `{ year: 'numeric', month: 'short' }` (`i18nTime` with `accuracy: 'month'`).
    pub fn journal_month_title(&self, locale: MobileLocale, date: &str) -> String {
        let Some((year, month, _)) = parse_iso_date_parts(date, false) else {
            return date.to_owned();
        };
        let index = month - 1;
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("{} {year}", EN_MONTHS[index]),
            MobileLocale::ZhHans => format!("{year}年{month}月"),
            MobileLocale::Ar => format!("{} {}", AR_MONTHS[index], eastern_arabic_digits(year)),
        }
    }

    /// Calendar day of the ISO date `date`, matching `i18nTime` with `{ absolute: { accuracy: 'day' } }`.
    pub fn journal_day_title(&self, locale: MobileLocale, date: &str) -> String {
        let Some((year, month, Some(day))) = parse_iso_date_parts(date, true) else {
            return date.to_owned();
        };
        let index = month - 1;
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => {
                format!("{} {day}, {year}", EN_MONTHS[index])
            }
            MobileLocale::ZhHans => format!("{year}年{month}月{day}日"),
            MobileLocale::Ar => format!(
                "{} {} {}",
                eastern_arabic_digits(&day.to_string()),
                AR_MONTHS[index],
                eastern_arabic_digits(year),
            ),
        }
    }

    pub fn device_expires_label(&self, locale: MobileLocale, formatted_utc: &str) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("Expires {formatted_utc}"),
            MobileLocale::ZhHans => format!("过期时间 {formatted_utc}"),
            MobileLocale::Ar => format!("تنتهي الصلاحية {formatted_utc}"),
        }
    }

    pub fn device_last_used_label(&self, locale: MobileLocale, formatted: &str) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("Last used {formatted}"),
            MobileLocale::ZhHans => format!("上次使用 {formatted}"),
            MobileLocale::Ar => format!("آخر استخدام {formatted}"),
        }
    }

    pub fn device_confirm_title(&self, locale: MobileLocale, device_name: &str) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("Sign out {device_name}?"),
            MobileLocale::ZhHans => format!("确认退出 {device_name}？"),
            MobileLocale::Ar => format!("تسجيل الخروج من {device_name}؟"),
        }
    }

    pub fn device_confirm_all_title(&self, locale: MobileLocale) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => "Sign out every device?".to_string(),
            MobileLocale::ZhHans => "退出所有设备？".to_string(),
            MobileLocale::Ar => "تسجيل الخروج من جميع الأجهزة؟".to_string(),
        }
    }

    pub fn flags_enabled(&self, locale: MobileLocale, enabled: usize, total: usize) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("{enabled} of {total} on"),
            MobileLocale::ZhHans => format!("已开启 {enabled}/{total}"),
            MobileLocale::Ar => format!("{enabled} من {total} مفعّلة"),
        }
    }

    /// Label of a workspace sync status, with the count of local updates still to push.
    pub fn sync_status_label(&self, status: WorkspaceSyncStatus) -> String {
        let (label, pending) = match status {
            WorkspaceSyncStatus::Synced => (self.sync_synced, 0),
            WorkspaceSyncStatus::Syncing { pending_updates } => {
                (self.sync_syncing, pending_updates)
            }
            WorkspaceSyncStatus::Connecting => (self.sync_connecting, 0),
            WorkspaceSyncStatus::ReconnectScheduled {
                pending_updates, ..
            } => (self.sync_offline, pending_updates),
            WorkspaceSyncStatus::Offline => (self.sync_offline, 0),
            WorkspaceSyncStatus::AuthRequired | WorkspaceSyncStatus::PermissionRevoked => {
                (self.sync_auth_required, 0)
            }
        };
        if pending > 0 {
            format!("{label} ({pending})")
        } else {
            label.to_string()
        }
    }

    pub fn resend_wait_label(&self, seconds: u64) -> String {
        if self.cancel_label == "取消" {
            format!("请等待 {seconds} 秒后重发")
        } else if self.cancel_label == "إلغاء" {
            format!("أعد الإرسال خلال {seconds} ث")
        } else {
            format!("Resend in {seconds}s")
        }
    }

    pub fn unsynced_sign_out_warning(&self, locale: MobileLocale, pending_count: usize) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => {
                format!("{pending_count} local changes have not synced yet.")
            }
            MobileLocale::ZhHans => {
                format!("仍有 {pending_count} 条本地修改尚未同步。")
            }
            MobileLocale::Ar => {
                format!("لا تزال هناك {pending_count} تغييرات محلية غير متزامنة.")
            }
        }
    }

    pub fn multi_location_label(&self, locale: MobileLocale, count: usize) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("In {count} locations"),
            MobileLocale::ZhHans => format!("位于 {count} 个位置"),
            MobileLocale::Ar => format!("في {count} مواقع"),
        }
    }

    pub fn owner_multi_location_label(
        &self,
        locale: MobileLocale,
        owner_title: &str,
        count: usize,
    ) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => {
                format!("{owner_title} · In {count} locations")
            }
            MobileLocale::ZhHans => format!("{owner_title} · 位于 {count} 个位置"),
            MobileLocale::Ar => format!("{owner_title} · في {count} مواقع"),
        }
    }

    pub fn compact_owner_multi_location_label(
        &self,
        locale: MobileLocale,
        owner_title: &str,
        count: usize,
    ) -> String {
        let short = truncate_display_width(owner_title, 28);
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("{short} · {count} places"),
            MobileLocale::ZhHans => format!("{short} · {count} 处"),
            MobileLocale::Ar => format!("{short} · {count} مواقع"),
        }
    }

    /// Label of the button that shows the `count` hidden properties of `Doc Info`, or hides
    /// them again once shown.
    pub fn property_toggle_label(&self, locale: MobileLocale, count: usize, shown: bool) -> String {
        match (locale, shown) {
            (MobileLocale::En | MobileLocale::RtlFallback, false) if count == 1 => {
                "1 more property".to_string()
            }
            (MobileLocale::En | MobileLocale::RtlFallback, false) => {
                format!("{count} more properties")
            }
            (MobileLocale::En | MobileLocale::RtlFallback, true) if count == 1 => {
                "hide 1 property".to_string()
            }
            (MobileLocale::En | MobileLocale::RtlFallback, true) => {
                format!("hide {count} properties")
            }
            (MobileLocale::ZhHans, false) => format!("还有 {count} 个属性"),
            (MobileLocale::ZhHans, true) => format!("隐藏了 {count} 个属性"),
            (MobileLocale::Ar, false) if count == 1 => format!("{count} خاصية أخرى"),
            (MobileLocale::Ar, false) => format!("{count} المزيد من الخصائص"),
            (MobileLocale::Ar, true) if count == 1 => format!("إخفاء {count} خاصية"),
            (MobileLocale::Ar, true) => format!("إخفاء {count} خصائص"),
        }
    }

    pub fn backlinks_pill_label(
        &self,
        locale: MobileLocale,
        count: usize,
        is_ready: bool,
    ) -> String {
        match (locale, is_ready) {
            (MobileLocale::En | MobileLocale::RtlFallback, true) if count == 0 => {
                self.backlinks_ready_zero.to_string()
            }
            (MobileLocale::En | MobileLocale::RtlFallback, true) => format!("{count} Backlinks"),
            (MobileLocale::En | MobileLocale::RtlFallback, false) => {
                format!("At least {count} Backlinks (Indexing)")
            }
            (MobileLocale::ZhHans, true) if count == 0 => self.backlinks_ready_zero.to_string(),
            (MobileLocale::ZhHans, true) => format!("{count} 处反向链接"),
            (MobileLocale::ZhHans, false) => format!("已发现 {count} 处（索引中）"),
            (MobileLocale::Ar, true) if count == 0 => self.backlinks_ready_zero.to_string(),
            (MobileLocale::Ar, true) => format!("روابط خلفية ({count})"),
            (MobileLocale::Ar, false) => format!("روابط خلفية ({count}+ · جارٍ الفهرسة)"),
        }
    }
}

const EN_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

const AR_MONTHS: [&str; 12] = [
    "يناير",
    "فبراير",
    "مارس",
    "أبريل",
    "مايو",
    "يونيو",
    "يوليو",
    "أغسطس",
    "سبتمبر",
    "أكتوبر",
    "نوفمبر",
    "ديسمبر",
];

fn parse_iso_date_parts(date: &str, require_day: bool) -> Option<(&str, usize, Option<u32>)> {
    let mut parts = date.split('-');
    let year = parts.next().filter(|y| y.parse::<u32>().is_ok())?;
    let month = parts
        .next()
        .and_then(|m| m.parse::<usize>().ok())
        .filter(|m| (1..=12).contains(m))?;
    if !require_day {
        return Some((year, month, None));
    }
    let day = parts
        .next()
        .and_then(|d| d.parse::<u32>().ok())
        .filter(|d| (1..=31).contains(d))?;
    if parts.next().is_some() {
        return None;
    }
    Some((year, month, Some(day)))
}

fn eastern_arabic_digits(input: &str) -> String {
    input
        .chars()
        .map(|ch| {
            ch.to_digit(10)
                .and_then(|d| char::from_u32(0x0660 + d))
                .unwrap_or(ch)
        })
        .collect()
}

fn char_display_width(ch: char) -> usize {
    if ch.is_ascii() { 1 } else { 2 }
}

fn truncate_display_width(text: &str, max_units: usize) -> String {
    let total: usize = text.chars().map(char_display_width).sum();
    if total <= max_units {
        return text.to_string();
    }
    let budget = max_units.saturating_sub(2);
    let mut used = 0usize;
    let mut prefix = String::new();
    for ch in text.chars() {
        let w = char_display_width(ch);
        if used + w > budget {
            break;
        }
        prefix.push(ch);
        used += w;
    }
    format!("{}…", prefix.trim_end())
}

#[cfg(test)]
mod tests {
    use super::MobileLocale;

    #[test]
    fn journal_month_title_follows_the_locale_month_format() {
        for (locale, date, title) in [
            (MobileLocale::En, "2026-12-08", "Dec 2026"),
            (MobileLocale::RtlFallback, "2024-02-29", "Feb 2024"),
            (MobileLocale::ZhHans, "2026-12-08", "2026年12月"),
            (MobileLocale::Ar, "2026-01-31", "يناير ٢٠٢٦"),
            (MobileLocale::En, "not-a-date", "not-a-date"),
            (MobileLocale::En, "2026-13-01", "2026-13-01"),
        ] {
            assert_eq!(
                locale.strings().journal_month_title(locale, date),
                title,
                "{locale:?} {date}"
            );
        }
    }

    #[test]
    fn journal_day_title_follows_the_locale_day_format() {
        for (locale, date, title) in [
            (MobileLocale::En, "2026-11-27", "Nov 27, 2026"),
            (MobileLocale::En, "2026-12-05", "Dec 5, 2026"),
            (MobileLocale::RtlFallback, "2024-02-29", "Feb 29, 2024"),
            (MobileLocale::ZhHans, "2026-11-27", "2026年11月27日"),
            (MobileLocale::Ar, "2026-11-27", "٢٧ نوفمبر ٢٠٢٦"),
            (MobileLocale::En, "2026-13-01", "2026-13-01"),
            (MobileLocale::En, "2026-11-32", "2026-11-32"),
        ] {
            assert_eq!(
                locale.strings().journal_day_title(locale, date),
                title,
                "{locale:?} {date}"
            );
        }
    }
}
