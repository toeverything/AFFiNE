//! Timestamps and error messages of the native `General -> Backup` settings page.

use ui_i18n::Locale;

use crate::views_extra::short_date_and_clock;

fn is_path_token(token: &str) -> bool {
    let t =
        token.trim_matches(|c: char| matches!(c, '\'' | '"' | '`' | '(' | ')' | ',' | ';' | ':'));
    let b = t.as_bytes();
    let unix_abs = t.starts_with('/') && t.len() > 1;
    let rel_path = t.contains('/') || t.contains('\\');
    let win_drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    unix_abs
        || rel_path
        || win_drive
        || t.starts_with("\\\\")
        || t.starts_with("~/")
        || t.to_ascii_lowercase().contains("deleted-workspaces")
}

fn looks_like_host_path(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "deleted-workspaces",
        "/users/",
        "/home/",
        "/var/",
        "/tmp/",
        "/private/",
        "/library/",
        "\\users\\",
        "appdata\\",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        || text.split_whitespace().any(is_path_token)
}

/// Format an archive UTC timestamp (in milliseconds) as a localized `(date, time)` pair
/// matching JS `i18nTime` `{ absolute: { accuracy: 'day' } }` and
/// `{ absolute: { accuracy: 'minute', noDate: true, noYear: true } }`
/// using an explicit UTC offset in minutes.
pub(super) fn format_archived_at_with_offset(
    ms: i64,
    offset_minutes: i32,
    locale: Locale,
) -> (String, String) {
    short_date_and_clock(ms, offset_minutes, locale)
}

/// Strip host filesystem paths and raw `(os error N)` suffixes from archive error messages
/// before displaying them in the settings UI.
pub(super) fn sanitize_error(raw: &str) -> String {
    let first = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let segs: Vec<&str> = first.split(": ").collect();
    let candidate = if segs.iter().any(|seg| looks_like_host_path(seg)) {
        segs.iter()
            .rev()
            .find(|seg| !seg.trim().is_empty() && !looks_like_host_path(seg))
            .copied()
            .unwrap_or("")
            .to_owned()
    } else {
        first.to_owned()
    };
    let trimmed = candidate.trim();
    let no_os = trimmed
        .rfind(" (os error ")
        .filter(|_| trimmed.ends_with(')'))
        .map_or(trimmed, |idx| trimmed[..idx].trim_end());
    let clean = no_os
        .trim()
        .trim_matches(|c: char| matches!(c, ':' | '-' | '—' | ';'))
        .trim();
    if clean.is_empty()
        || clean.contains('/')
        || clean.contains('\\')
        || looks_like_host_path(clean)
    {
        "Storage I/O error".to_owned()
    } else {
        clean.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use ui_i18n::Locale;

    use super::{format_archived_at_with_offset, sanitize_error};

    #[test]
    fn archived_timestamp_formats_local_date_and_time_across_day_boundaries_and_locales() {
        // 2026-12-08 00:00:00 UTC is 1_796_688_000_000 ms.
        // 2026-09-02 05:29:00 UTC is 1_788_326_940_000 ms.
        const BASE_MS: i64 = 1_796_688_000_000;
        const SEP_02_05_29_UTC: i64 = 1_788_326_940_000;
        let utc_23_30 = BASE_MS + 23 * 3_600_000 + 30 * 60_000;
        let utc_02_15 = BASE_MS + 2 * 3_600_000 + 15 * 60_000;
        for (ms, offset_min, locale, expected_date, expected_time, expected_full) in [
            (
                utc_23_30,
                0,
                Locale::En,
                "Dec 8, 2026",
                "11:30 PM",
                "Deleted on Dec 8, 2026 at 11:30 PM",
            ),
            (
                utc_23_30,
                9 * 60,
                Locale::En,
                "Dec 9, 2026",
                "8:30 AM",
                "Deleted on Dec 9, 2026 at 8:30 AM",
            ),
            (
                utc_02_15,
                -5 * 60,
                Locale::En,
                "Dec 7, 2026",
                "9:15 PM",
                "Deleted on Dec 7, 2026 at 9:15 PM",
            ),
            (
                utc_02_15,
                5 * 60 + 30,
                Locale::En,
                "Dec 8, 2026",
                "7:45 AM",
                "Deleted on Dec 8, 2026 at 7:45 AM",
            ),
            (
                utc_23_30,
                8 * 60,
                Locale::ZhHans,
                "2026年12月9日",
                "07:30",
                "已于2026年12月9日 07:30删除",
            ),
            (
                utc_23_30,
                8 * 60,
                Locale::ZhTw,
                "2026年12月9日",
                "上午7:30",
                "已於 2026年12月9日 上午7:30 刪除",
            ),
            (
                utc_23_30,
                9 * 60,
                Locale::Ja,
                "2026年12月9日",
                "8:30",
                "2026年12月9日 8:30 に削除されました",
            ),
            (
                utc_23_30,
                0,
                Locale::De,
                "8. Dez. 2026",
                "23:30",
                "Gelöscht am 8. Dez. 2026 um 23:30",
            ),
            (
                utc_23_30,
                0,
                Locale::Fr,
                "8 déc. 2026",
                "23:30",
                "Supprimé le 8 déc. 2026 à 23:30",
            ),
            (
                utc_23_30,
                0,
                Locale::Es,
                "8 dic 2026",
                "23:30",
                "Eliminado el 8 dic 2026 a las 23:30",
            ),
            (
                SEP_02_05_29_UTC,
                0,
                Locale::Es,
                "2 sept 2026",
                "5:29",
                "Eliminado el 2 sept 2026 a las 5:29",
            ),
            (
                utc_23_30,
                0,
                Locale::EsAr,
                "8 de dic de 2026",
                "23:30",
                "Eliminado el 8 de dic de 2026 a las 23:30",
            ),
            (
                SEP_02_05_29_UTC,
                0,
                Locale::EsAr,
                "2 de sep de 2026",
                "05:29",
                "Eliminado el 2 de sep de 2026 a las 05:29",
            ),
            (
                SEP_02_05_29_UTC,
                0,
                Locale::EsCl,
                "2 sep 2026",
                "05:29",
                "Eliminado el 2 sep 2026 a las 05:29",
            ),
            (
                utc_23_30,
                9 * 60,
                Locale::Ko,
                "2026년 12월 9일",
                "오전 8:30",
                "2026년 12월 9일 오전 8:30에 삭제됨",
            ),
            (
                SEP_02_05_29_UTC,
                0,
                Locale::Ko,
                "2026년 9월 2일",
                "오전 5:29",
                "2026년 9월 2일 오전 5:29에 삭제됨",
            ),
            (
                utc_23_30,
                -3 * 60,
                Locale::PtBr,
                "8 de dez. de 2026",
                "20:30",
                "Excluído em 8 de dez. de 2026 às 20:30",
            ),
            (
                SEP_02_05_29_UTC,
                0,
                Locale::PtBr,
                "2 de set. de 2026",
                "05:29",
                "Excluído em 2 de set. de 2026 às 05:29",
            ),
            (
                utc_23_30,
                0,
                Locale::Ru,
                "Dec 8, 2026",
                "11:30 PM",
                "Deleted on Dec 8, 2026 at 11:30 PM",
            ),
        ] {
            let (date, time) = format_archived_at_with_offset(ms, offset_min, locale);
            assert_eq!(
                (date.as_str(), time.as_str()),
                (expected_date, expected_time),
                "ms={ms} offset={offset_min} locale={locale:?}"
            );
            assert_eq!(
                affine_i18n::settings_backup_deleted_on(locale, &date, &time),
                expected_full,
                "ms={ms} offset={offset_min} locale={locale:?}"
            );
        }
    }

    #[test]
    fn sanitize_error_strips_host_paths_and_os_error_suffixes() {
        for (raw, expected) in [
            ("disk full", "disk full"),
            (
                "stat /Users/alice/Library/Application Support/AFFiNE/deleted-workspaces/ws-1.affine: Permission denied (os error 13)",
                "Permission denied",
            ),
            (
                "failed to read /home/bob/.local/share/affine/deleted-workspaces/arch-1: No such file or directory (os error 2)",
                "No such file or directory",
            ),
            (
                "open C:\\Users\\lin\\AppData\\Local\\AFFiNE\\deleted-workspaces\\ws.affine: Access is denied",
                "Access is denied",
            ),
            (
                "stat /archive.db: Permission denied (os error 13)",
                "Permission denied",
            ),
            (
                "open /Volumes/Team: 2026/private.db: Permission denied",
                "Permission denied",
            ),
            (
                "/Users/alice/deleted-workspaces/ws-1.affine",
                "Storage I/O error",
            ),
        ] {
            let got = sanitize_error(raw);
            assert_eq!(got, expected, "raw={raw}");
            assert!(!got.contains("/archive.db") && !got.contains("2026/private.db"));
        }
    }
}
