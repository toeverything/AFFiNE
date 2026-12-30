//! Locale formats that the text catalog cannot hold: dates of the journals, the layout
//! direction, labels that join catalog texts, and the ordered text keys of fixed lists.
//! A locale without its own date format uses the `en` format.

use affine_client::{WorkspaceSyncStatus, remote::NotificationKind};
use affine_i18n::Key;
use ui::Direction;
use ui_i18n::Locale;

/// Short weekday names from the first day of the week ([`WEEK_START_DAY`], Sunday) to Saturday.
pub const WEEKDAY_SHORT: [Key; 7] = [
    Key::MobileShellWeekdayShortSun,
    Key::MobileShellWeekdayShortMon,
    Key::MobileShellWeekdayShortTue,
    Key::MobileShellWeekdayShortWed,
    Key::MobileShellWeekdayShortThu,
    Key::MobileShellWeekdayShortFri,
    Key::MobileShellWeekdayShortSat,
];

/// First day of a calendar week, counted from Sunday (`0`) to Saturday (`6`). `0.27.5` loads
/// no dayjs locale, so `dayjs().startOf('week')` starts each week on Sunday in every language.
pub const WEEK_START_DAY: i64 = 0;

/// Weekday labels of the journal date picker from [`WEEK_START_DAY`] on. Splits
/// `mobile.journal.week_days` (`com.affine.calendar-date-picker.week-days`) at `,` or Arabic `،`
/// and trims spaces (while `0.27.5` splits only at `,`).
pub fn journal_week_days(locale: Locale) -> impl Iterator<Item = &'static str> {
    Key::MobileJournalWeekDays
        .t(locale)
        .split([',', '،'])
        .map(str::trim)
}

/// Inline direction of the shell layout for `locale`.
pub const fn direction(locale: Locale) -> Direction {
    if locale.is_rtl() {
        Direction::Rtl
    } else {
        Direction::Ltr
    }
}

/// Title of the section of a database row that links to a document: the database name, or
/// `unnamed`, and `Properties`, as `0.27.5` `DatabaseBacklinkRow` writes it.
pub fn database_backlink_title(locale: Locale, database_name: &str) -> String {
    let name = if database_name.trim().is_empty() {
        Key::DocHistoryUnnamed.t(locale)
    } else {
        database_name
    };
    format!("{name} {}", Key::DesktopMenuProperties.t(locale))
}

/// Year and month of the ISO date `date`, as `Intl.DateTimeFormat` writes them with
/// `{ year: 'numeric', month: 'short' }` (`i18nTime` with `accuracy: 'month'`).
pub fn journal_month_title(locale: Locale, date: &str) -> String {
    let Some((year, month, _)) = parse_iso_date_parts(date, false) else {
        return date.to_owned();
    };
    let index = month - 1;
    match locale {
        Locale::ZhHans => format!("{year}年{month}月"),
        Locale::Ar => format!("{} {}", AR_MONTHS[index], eastern_arabic_digits(year)),
        _ => format!("{} {year}", EN_MONTHS[index]),
    }
}

/// Calendar day of the ISO date `date`, matching `i18nTime` with `{ absolute: { accuracy: 'day' } }`.
pub fn journal_day_title(locale: Locale, date: &str) -> String {
    let Some((year, month, Some(day))) = parse_iso_date_parts(date, true) else {
        return date.to_owned();
    };
    let index = month - 1;
    match locale {
        Locale::ZhHans => format!("{year}年{month}月{day}日"),
        Locale::Ar => format!(
            "{} {} {}",
            eastern_arabic_digits(&day.to_string()),
            AR_MONTHS[index],
            eastern_arabic_digits(year),
        ),
        _ => format!("{} {day}, {year}", EN_MONTHS[index]),
    }
}

/// Label of a workspace sync status, with the count of local updates still to push.
pub fn sync_status_label(locale: Locale, status: WorkspaceSyncStatus) -> String {
    let (key, pending) = match status {
        WorkspaceSyncStatus::Synced => (Key::MobileShellSyncSynced, 0),
        WorkspaceSyncStatus::Syncing { pending_updates } => {
            (Key::MobileShellSyncSyncing, pending_updates)
        }
        WorkspaceSyncStatus::Connecting => (Key::MobileShellSyncConnecting, 0),
        WorkspaceSyncStatus::Failed { pending_updates } => {
            (Key::MobileShellSyncFailed, pending_updates)
        }
        WorkspaceSyncStatus::OfflineWithPending { pending_updates }
        | WorkspaceSyncStatus::ReconnectScheduled {
            pending_updates, ..
        } => (Key::MobileShellSyncOffline, pending_updates),
        WorkspaceSyncStatus::Offline => (Key::MobileShellSyncOffline, 0),
        WorkspaceSyncStatus::AuthRequired | WorkspaceSyncStatus::PermissionRevoked => {
            (Key::MobileShellSyncAuthRequired, 0)
        }
    };
    let label = key.t(locale);
    if pending > 0 {
        format!("{label} ({pending})")
    } else {
        label.to_string()
    }
}

/// Label of the quick-create row of `Search` (`New "<query>" page`,
/// `com.affine.cmdk.affine.create-new-page-as`).
///
/// Wraps `query` in Unicode First-Strong Isolate (`\u{2068}...\u{2069}`) for RTL locales so
/// Latin queries and trailing punctuation do not invert surrounding quotes under RTL shaping.
pub fn create_doc_query_label(locale: Locale, query: &str) -> String {
    if locale.is_rtl() {
        let isolated = ui_kit::bidi_isolate(query);
        affine_i18n::shell_workbench_create_new_page(locale, &isolated)
    } else {
        affine_i18n::shell_workbench_create_new_page(locale, &query)
    }
}

/// Label of the backlinks pill: the count, or the count found so far while indexing.
pub fn backlinks_pill_label(locale: Locale, count: usize, is_ready: bool) -> String {
    match (is_ready, count) {
        (true, 0) => Key::MobileShellBacklinksReadyZero.t(locale).to_string(),
        (true, _) => affine_i18n::mobile_doc_info_backlinks_count(locale, count as u64),
        (false, _) => affine_i18n::mobile_doc_info_backlinks_indexing(locale, count as u64),
    }
}

/// Label of the button that shows the `count` hidden properties of `Doc Info`, or hides them
/// again once shown.
pub fn property_toggle_label(locale: Locale, count: usize, shown: bool) -> String {
    let count = count as u64;
    if shown {
        affine_i18n::mobile_doc_info_hide_properties(locale, count)
    } else {
        affine_i18n::mobile_doc_info_more_properties(locale, count)
    }
}

/// The title of a notification row.
pub fn notification_kind_title(locale: Locale, kind: &NotificationKind) -> &'static str {
    let key = match kind {
        NotificationKind::Comment => Key::MobileDiscussionKindComment,
        NotificationKind::CommentMention | NotificationKind::Mention => {
            Key::MobileDiscussionKindMention
        }
        NotificationKind::Invitation => Key::MobileDiscussionKindInvitation,
        NotificationKind::InvitationAccepted => Key::MobileDiscussionKindInvitationAccepted,
        NotificationKind::InvitationBlocked => Key::MobileDiscussionKindInvitationBlocked,
        NotificationKind::InvitationRejected => Key::MobileDiscussionKindInvitationRejected,
        NotificationKind::InvitationReviewApproved => Key::MobileDiscussionKindReviewApproved,
        NotificationKind::InvitationReviewDeclined => Key::MobileDiscussionKindReviewDeclined,
        NotificationKind::InvitationReviewRequest => Key::MobileDiscussionKindReviewRequest,
        NotificationKind::Other(_) => Key::MobileDiscussionKindOther,
    };
    key.t(locale)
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

#[cfg(test)]
mod tests {
    use affine_i18n::Key;
    use ui_i18n::Locale;

    use super::{create_doc_query_label, journal_day_title, journal_month_title};

    #[test]
    fn create_doc_query_label_uses_official_translations_and_isolates_rtl_queries() {
        for (locale, expected) in [
            (Locale::En, "New \"Sync\" page"),
            (Locale::Es, "Nueva página \"Sync\""),
            (Locale::EsAr, "Nueva página \"Sync\""),
            (Locale::EsCl, "Nueva página \"Sync\""),
            (Locale::It, "Nuova pagina \"Sync\""),
            (Locale::PtBr, "Nova página \"Sync\""),
            (Locale::Ko, "새 \"Sync\" 페이지"),
            (Locale::Ru, "Новый документ \"Sync\""),
            (Locale::Pl, "Nowa strona \"Sync\""),
            (Locale::Hu, "Új „Sync” oldal"),
            (Locale::Tr, "Yeni \"Sync\" sayfası"),
            (Locale::Ca, "Nova pàgina \"Sync\""),
            (Locale::SvSe, "Ny sida \"Sync\""),
            (Locale::Kk, "Жаңа «Sync» беті"),
            (Locale::Uk, "Нова сторінка \"Sync\""),
            (Locale::Da, "New \"Sync\" page"),
            (Locale::Hi, "New \"Sync\" page"),
            (Locale::NbNo, "New \"Sync\" page"),
            (Locale::Fa, "صفحه جدید \"\u{2068}Sync\u{2069}\""),
            (Locale::Ar, "جديد \"\u{2068}Sync\u{2069}\" صفحة"),
            (Locale::Ur, "نیا \"\u{2068}Sync\u{2069}\" صفحہ"),
        ] {
            let label = create_doc_query_label(locale, "Sync");
            assert_eq!(label, expected, "{locale:?}");
            assert_eq!(
                label.contains('\u{2068}') && label.contains('\u{2069}'),
                locale.is_rtl(),
                "bidi isolate markers for {locale:?}"
            );
        }

        for (locale, expected) in [
            (Locale::Es, "No se encontraron resultados"),
            (Locale::EsAr, "No se encontraron resultados"),
            (Locale::EsCl, "No se encontraron resultados"),
            (Locale::It, "Nessun risultato trovato"),
            (Locale::PtBr, "Nenhum resultado encontrado"),
            (Locale::Ko, "결과를 찾을 수 없습니다"),
            (Locale::Ru, "Не найдено результатов"),
            (Locale::Fa, "نتیجه‌ای یافت نشد"),
            (Locale::Pl, "Nie znaleziono wyników"),
            (Locale::Hu, "Nincs találat"),
            (Locale::Tr, "Sonuç bulunamadı"),
            (Locale::Ca, "No s'han trobat resultats"),
            (Locale::SvSe, "Inga resultat hittades"),
            (Locale::Kk, "Нәтиже табылмады"),
            (Locale::Uk, "Нічого не знайдено"),
            (Locale::Ur, "کوئی نتیجہ نہیں ملا"),
        ] {
            assert_eq!(
                Key::MobileShellSearchNoResults.t(locale),
                expected,
                "{locale:?}"
            );
        }
    }

    #[test]
    fn journal_month_title_follows_the_locale_month_format() {
        for (locale, date, title) in [
            (Locale::En, "2026-12-08", "Dec 2026"),
            (Locale::Fa, "2024-02-29", "Feb 2024"),
            (Locale::ZhHans, "2026-12-08", "2026年12月"),
            (Locale::Ar, "2026-01-31", "يناير ٢٠٢٦"),
            (Locale::En, "not-a-date", "not-a-date"),
            (Locale::En, "2026-13-01", "2026-13-01"),
        ] {
            assert_eq!(
                journal_month_title(locale, date),
                title,
                "{locale:?} {date}"
            );
        }
    }

    #[test]
    fn journal_day_title_follows_the_locale_day_format() {
        for (locale, date, title) in [
            (Locale::En, "2026-11-27", "Nov 27, 2026"),
            (Locale::En, "2026-12-05", "Dec 5, 2026"),
            (Locale::Fa, "2024-02-29", "Feb 29, 2024"),
            (Locale::ZhHans, "2026-11-27", "2026年11月27日"),
            (Locale::Ar, "2026-11-27", "٢٧ نوفمبر ٢٠٢٦"),
            (Locale::En, "2026-13-01", "2026-13-01"),
            (Locale::En, "2026-11-32", "2026-11-32"),
        ] {
            assert_eq!(journal_day_title(locale, date), title, "{locale:?} {date}");
        }
    }
}
