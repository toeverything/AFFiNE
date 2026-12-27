//! Timestamps and error messages of the native `General -> Backup` settings page.

use blocksuite_editor::block_flow::civil_from_days;

const DAY_MS: i64 = 86_400_000;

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

/// Format an archive UTC timestamp (in milliseconds) as local `YYYY-MM-DD HH:MM`
/// using an explicit UTC offset in minutes.
pub(super) fn format_archived_at_with_offset(ms: i64, offset_minutes: i32) -> String {
    let local_ms = ms.saturating_add(i64::from(offset_minutes) * 60_000);
    let days = local_ms.div_euclid(DAY_MS);
    let total_minutes = local_ms.rem_euclid(DAY_MS) / 60_000;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        total_minutes / 60,
        total_minutes % 60
    )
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
    use super::{format_archived_at_with_offset, sanitize_error};

    #[test]
    fn archived_timestamp_formats_local_date_and_time_across_day_boundaries() {
        // 2026-12-08 00:00:00 UTC is 1_796_688_000_000 ms.
        const BASE_MS: i64 = 1_796_688_000_000;
        let utc_23_30 = BASE_MS + 23 * 3_600_000 + 30 * 60_000;
        let utc_02_15 = BASE_MS + 2 * 3_600_000 + 15 * 60_000;
        for (ms, offset_min, expected) in [
            (utc_23_30, 0, "2026-12-08 23:30"),
            (utc_23_30, 9 * 60, "2026-12-09 08:30"),
            (utc_23_30, 8 * 60, "2026-12-09 07:30"),
            (utc_02_15, -5 * 60, "2026-12-07 21:15"),
            (utc_02_15, 5 * 60 + 30, "2026-12-08 07:45"),
        ] {
            assert_eq!(
                format_archived_at_with_offset(ms, offset_min),
                expected,
                "ms={ms} offset={offset_min}"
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
