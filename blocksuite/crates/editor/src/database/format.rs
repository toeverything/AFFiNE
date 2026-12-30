//! Formatting helpers for `affine:database` property values (`number`, `date`, `progress`,
//! `created-time`, `select`/`multi-select` tag colors) with `BidiIsolation::LtrIsolate`.

use ui::Hsla;

use crate::{
    block_flow::civil_from_days,
    i18n::{Key, Locale},
    theme::PlaygroundTheme,
};

/// Unicode bidi isolation mode for formatted inline tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BidiIsolation {
    None,
    /// Wraps strong LTR tokens (numbers, currency, percentages, dates, URLs, emails, formulas)
    /// in `\u{2066}...\u{2069}` (LRI..PDI) so they never reorder inside Arabic/Hebrew RTL contexts.
    LtrIsolate,
}

/// Wrap `text` according to `mode`.
pub fn isolate_bidi(text: &str, mode: BidiIsolation) -> String {
    match mode {
        BidiIsolation::None => text.to_string(),
        BidiIsolation::LtrIsolate => isolate_ltr(text),
    }
}

/// Wrap a strong-LTR formatted value in `\u{2066}...\u{2069}` (LRI..PDI).
pub fn isolate_ltr(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    format!("\u{2066}{text}\u{2069}")
}

/// Maximum decimal places allowed by BlockSuite `0.27.5` `number-format-bar.ts`.
pub const MAX_NUMBER_DECIMALS: usize = 8;

/// Read and clamp the `decimal` count from a `number` column's `data` object.
pub fn number_column_decimals(data: &serde_json::Value) -> Option<usize> {
    let val = data.get("decimal")?;
    let raw = val
        .as_u64()
        .map(|d| d as usize)
        .or_else(|| val.as_i64().filter(|&d| d >= 0).map(|d| d as usize))
        .or_else(|| {
            val.as_f64()
                .filter(|d| d.is_finite() && *d >= 0.0)
                .map(|d| d.trunc() as usize)
        })?;
    Some(raw.min(MAX_NUMBER_DECIMALS))
}

/// Effective decimal places for a `number` column, matching BlockSuite `0.27.5`
/// `cell-renderer.ts:27` and `number-format-bar.ts:125` (`(data.decimal as number) ?? 0`).
pub fn effective_number_column_decimals(data: &serde_json::Value) -> usize {
    number_column_decimals(data).unwrap_or(0)
}

/// Format the `number` cell `value` with the `format` and `decimal` settings of its column
/// `data`, as every view shows it.
pub fn format_number_cell(value: f64, data: &serde_json::Value) -> String {
    let format = data
        .get("format")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("number");
    let decimals = Some(effective_number_column_decimals(data));
    format_database_number(value, format, decimals)
}

/// Format a numeric database cell matching `0.27.5` `property-presets/number/utils/formatter.ts`,
/// using JS `Intl.NumberFormat` default `halfExpand` rounding (ties round away from zero),
/// wrapped in `BidiIsolation::LtrIsolate`.
pub fn format_database_number(value: f64, format: &str, decimals: Option<usize>) -> String {
    if !value.is_finite() {
        return String::new();
    }
    let negative = value.is_sign_negative() && value != 0.0;
    let abs = value.abs();
    let (prefix, suffix, shift_10, use_commas, default_decimals) = match format {
        "numberWithCommas" => ("", "", 0, true, None),
        "percent" => ("", "%", 2, false, Some(0)),
        "currencyUSD" => ("$", "", 0, true, Some(2)),
        "currencyEUR" => ("\u{20AC}", "", 0, true, Some(2)),
        "currencyGBP" => ("\u{00A3}", "", 0, true, Some(2)),
        "currencyCNY" => ("\u{00A5}", "", 0, true, Some(2)),
        "currencyYen" => ("\u{00A5}", "", 0, true, Some(0)),
        "currencyINR" => ("\u{20B9}", "", 0, true, Some(2)),
        _ => ("", "", 0, false, None),
    };
    let formatted_num = match decimals.or(default_decimals) {
        Some(d) => {
            let s = format_half_expand(abs, shift_10, d);
            if use_commas { insert_commas(&s) } else { s }
        }
        None => {
            let s = if abs.fract().abs() < 1e-9 {
                format_half_expand(abs, shift_10, 0)
            } else {
                let raw = format_half_expand(abs, shift_10, 4);
                raw.trim_end_matches('0').trim_end_matches('.').to_string()
            };
            if use_commas { insert_commas(&s) } else { s }
        }
    };
    let sign = if negative { "-" } else { "" };
    isolate_ltr(&format!("{sign}{prefix}{formatted_num}{suffix}"))
}

/// Format a finite non-negative number scaled by `10^shift_10` to `decimals` fractional
/// places using `halfExpand` rounding (ties round away from zero), matching JS
/// `Intl.NumberFormat` default rounding without binary-float scaling drift.
fn format_half_expand(abs: f64, shift_10: usize, decimals: usize) -> String {
    let raw = abs.to_string();
    let (raw_int, raw_frac) = raw.split_once('.').unwrap_or((raw.as_str(), ""));
    let mut digits = Vec::with_capacity(raw_int.len() + raw_frac.len() + shift_10 + decimals + 1);
    digits.extend_from_slice(raw_int.as_bytes());
    digits.extend_from_slice(raw_frac.as_bytes());

    let mut point = raw_int.len() + shift_10;
    if point > digits.len() {
        digits.resize(point, b'0');
    }
    let first_nonzero = digits[..point]
        .iter()
        .position(|&b| b != b'0')
        .unwrap_or(point.saturating_sub(1));
    if first_nonzero > 0 {
        digits.drain(..first_nonzero);
        point -= first_nonzero;
    }

    let target_len = point + decimals;
    if digits.len() <= target_len {
        digits.resize(target_len, b'0');
    } else {
        let round_up = digits[target_len] >= b'5';
        digits.truncate(target_len);
        if round_up {
            let mut carry = true;
            for d in digits.iter_mut().rev() {
                if *d < b'9' {
                    *d += 1;
                    carry = false;
                    break;
                }
                *d = b'0';
            }
            if carry {
                digits.insert(0, b'1');
                point += 1;
            }
        }
    }

    let mut out = String::with_capacity(digits.len() + 1);
    out.push_str(std::str::from_utf8(&digits[..point]).unwrap_or("0"));
    if decimals > 0 {
        out.push('.');
        out.push_str(std::str::from_utf8(&digits[point..]).unwrap_or(""));
    }
    out
}

fn insert_commas(num: &str) -> String {
    let (int_part, frac_part) = match num.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (num, None),
    };
    let mut out = String::with_capacity(int_part.len() + int_part.len() / 3 + 4);
    let len = int_part.len();
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if let Some(frac) = frac_part {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Format a database `date` timestamp (UTC ms) in `yyyy/MM/dd` at `offset_minutes` east of UTC,
/// matching `0.27.5` `date/cell-renderer.ts:133`, wrapped in `BidiIsolation::LtrIsolate`.
pub fn format_database_date(utc_ms: i64, offset_minutes: i32) -> String {
    let local_ms = utc_ms.saturating_add(i64::from(offset_minutes) * 60_000);
    let days = local_ms.div_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    isolate_ltr(&format!("{y:04}/{m:02}/{d:02}"))
}

/// Format a database `created-time` timestamp (UTC ms) in `yyyy-MM-dd HH:mm:ss` at
/// `offset_minutes`, matching `0.27.5` `created-time/cell-renderer.ts:29`, wrapped in
/// `BidiIsolation::LtrIsolate`.
pub fn format_database_created_time(utc_ms: i64, offset_minutes: i32) -> String {
    let local_ms = utc_ms.saturating_add(i64::from(offset_minutes) * 60_000);
    let days = local_ms.div_euclid(86_400_000);
    let rem_ms = local_ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let hh = rem_ms / 3_600_000;
    let mm = (rem_ms % 3_600_000) / 60_000;
    let ss = (rem_ms % 60_000) / 1_000;
    isolate_ltr(&format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}"))
}

/// Format `value` to 2 decimal places matching JS `Number.prototype.toFixed(2)`:
/// rounds the exact IEEE-754 `f64` value to the nearest hundredth with exact `.xx5`
/// midpoints rounded away from zero (in binary floating point, an exact odd multiple of
/// `1/200` is necessarily an odd multiple of `1/8 = 0.125`).
pub(super) fn format_js_fixed_2(value: f64) -> String {
    let value = if value == 0.0 { 0.0 } else { value };
    let abs = value.abs();
    if abs.is_finite() && abs < (1_u64 << 50) as f64 {
        let eighths = abs * 8.0;
        if eighths.fract() == 0.0 {
            let n = eighths as u64;
            if n % 2 == 1 {
                let cents = (n * 25).div_ceil(2);
                let sign = if value.is_sign_negative() { "-" } else { "" };
                return format!("{sign}{}.{:02}", cents / 100, cents % 100);
            }
        }
    }
    format!("{value:.2}")
}

/// Format a database `progress` value matching `0.27.5` `progress/cell-renderer.ts:109-147`.
///
/// Returns `(fill_ratio, is_complete, isolated_label)`:
/// - `fill_ratio` is clamped to `0.0..=1.0` for progress-bar track fill width;
/// - `is_complete` is `true` only when the raw value is strictly `100.0` (`progress === 100`);
/// - `isolated_label` renders the raw numeric value without a `%` suffix, wrapped in LRI..PDI.
pub fn format_database_progress(raw: f64) -> (f32, bool, String) {
    let raw = if raw.is_finite() {
        if raw == 0.0 { 0.0 } else { raw }
    } else {
        0.0
    };
    let ratio = (raw / 100.0).clamp(0.0, 1.0) as f32;
    let is_complete = raw == 100.0;
    (ratio, is_complete, isolate_ltr(&raw.to_string()))
}

/// Resolve a `select`/`multi-select` option color (`var(--affine-tag-*)`,
/// `var(--affine-v2-chip-label-*)`, or `#hex`) into `(pill_bg, pill_text)` with
/// readable contrast in both Light and Dark themes.
pub fn resolve_tag_color(raw: &str, theme: PlaygroundTheme) -> (Hsla, Hsla) {
    let palette = theme.palette();
    let trimmed = raw.trim();
    let bg = theme
        .css_color(trimmed)
        .or_else(|| theme.css_var(trimmed))
        .or_else(|| {
            // Map legacy `--affine-tag-*` names to v2 chip label tokens when needed.
            let lower = trimmed.to_ascii_lowercase();
            let v2_name = if lower.contains("red") {
                Some("--affine-v2-chip-label-red")
            } else if lower.contains("pink") || lower.contains("magenta") {
                Some("--affine-v2-chip-label-magenta")
            } else if lower.contains("orange") {
                Some("--affine-v2-chip-label-orange")
            } else if lower.contains("yellow") {
                Some("--affine-v2-chip-label-yellow")
            } else if lower.contains("green") {
                Some("--affine-v2-chip-label-green")
            } else if lower.contains("teal") {
                Some("--affine-v2-chip-label-teal")
            } else if lower.contains("blue") {
                Some("--affine-v2-chip-label-blue")
            } else if lower.contains("purple") {
                Some("--affine-v2-chip-label-purple")
            } else if lower.contains("gray") || lower.contains("grey") {
                Some("--affine-v2-chip-label-grey")
            } else if lower.contains("white") {
                Some("--affine-v2-chip-label-white")
            } else {
                None
            };
            v2_name.and_then(|name| theme.css_var(name))
        })
        .unwrap_or(palette.background_secondary);
    (bg, palette.text_primary)
}

/// Vivid accent color for a `select`/`multi-select` option (used for Phone calendar dots and
/// agenda left accent bars where pill background is too faint and light-mode text ink is black).
pub fn resolve_tag_accent(raw: &str, theme: PlaygroundTheme) -> Hsla {
    let lower = raw.trim().to_ascii_lowercase();
    let hex = if lower.contains("red") {
        "#E5484D"
    } else if lower.contains("pink") || lower.contains("magenta") {
        "#D6409F"
    } else if lower.contains("orange") {
        "#F76B15"
    } else if lower.contains("yellow") {
        "#E5A000"
    } else if lower.contains("green") {
        "#30A46C"
    } else if lower.contains("teal") {
        "#12A594"
    } else if lower.contains("blue") {
        "#1E96EB"
    } else if lower.contains("purple") {
        "#8E4EC6"
    } else if lower.contains("gray") || lower.contains("grey") {
        "#8E8D91"
    } else {
        return theme
            .css_color(raw.trim())
            .unwrap_or_else(|| theme.palette().brand);
    };
    theme
        .css_color(hex)
        .unwrap_or_else(|| theme.palette().brand)
}

/// Map a database column type to an `ui-tokens` icon name.
pub fn column_icon_name(col_type: &str) -> &'static str {
    match col_type {
        "title" => ui_tokens::icons::TITLE.name,
        "rich-text" => "TextIcon",
        "select" => ui_tokens::icons::SINGLE_SELECT.name,
        "tags" | "multi-select" => ui_tokens::icons::MULTI_SELECT.name,
        "number" => ui_tokens::icons::NUMBER.name,
        "date" | "created-time" => ui_tokens::icons::DATE_TIME.name,
        "checkbox" => "CheckBoxCheckLinearIcon",
        "progress" => ui_tokens::icons::PROGRESS.name,
        "link" => "LinkIcon",
        "image" => "ImageIcon",
        _ => ui_tokens::icons::INFORMATION.name,
    }
}

/// `labels` are the `(deleted, untitled)` texts of a reference without a title.
fn resolve_rich_text_inner(
    rt: &blocksuite_playground_doc::read::RichText,
    page_titles: &std::collections::BTreeMap<String, String>,
    display_mode: bool,
    (deleted_label, untitled): (&str, &str),
) -> String {
    if rt.delta.is_empty() {
        return rt.plain.clone();
    }
    let mut out = String::new();
    for op in &rt.delta {
        if let y_octo::TextDeltaOp::Insert { insert, format } = op {
            let ref_info = format
                .as_ref()
                .and_then(|f| f.get("reference"))
                .and_then(|r| match r {
                    y_octo::Any::Object(m) => {
                        let pid = match m.get("pageId") {
                            Some(y_octo::Any::String(s)) => Some(s.as_str()),
                            _ => None,
                        }?;
                        let alias = match m.get("title") {
                            Some(y_octo::Any::String(s)) if !s.is_empty() => Some(s.as_str()),
                            _ => None,
                        };
                        Some((pid, alias))
                    }
                    _ => None,
                });
            if let Some((pid, alias)) = ref_info {
                let title = match (alias, page_titles.get(pid)) {
                    (Some(a), _) => a,
                    (None, Some(s)) if !s.is_empty() => s.as_str(),
                    (None, Some(_)) => untitled,
                    (None, None) if !page_titles.is_empty() => deleted_label,
                    (None, None) => untitled,
                };
                if display_mode {
                    out.push('@');
                }
                out.push_str(title);
            } else if let y_octo::TextInsert::Text(s) = insert {
                out.push_str(s);
            }
        }
    }
    if out.is_empty() {
        rt.plain.clone()
    } else {
        out
    }
}

/// Resolve a `RichText` value to display text, expanding `@reference` (`LinkedPage`) embeds
/// against `page_titles` (`@<Title>`, `@Deleted page`, or `@Untitled`).
/// The toolbar search matches this text.
pub fn resolve_rich_text_plain(
    rt: &blocksuite_playground_doc::read::RichText,
    page_titles: &std::collections::BTreeMap<String, String>,
) -> String {
    resolve_rich_text_inner(rt, page_titles, true, ("Deleted page", "Untitled"))
}

/// [`resolve_rich_text_plain`] with the reference labels in `locale`, for display.
pub fn resolve_rich_text_display(
    rt: &blocksuite_playground_doc::read::RichText,
    page_titles: &std::collections::BTreeMap<String, String>,
    locale: Locale,
) -> String {
    let labels = (
        Key::EditorReferenceDeletedPage.t(locale),
        Key::EditorCommonUntitled.t(locale),
    );
    resolve_rich_text_inner(rt, page_titles, true, labels)
}

/// Resolve a `RichText` value for Filter / Sort / Group evaluation matching BlockSuite `0.27.5`
/// `blocks/database/src/utils/title-doc.ts` (`getTextWithResolvedReferences`, no `@` prefix,
/// `"Deleted doc"` for missing pages, honoring inline `reference.title` aliases).
pub fn resolve_rich_text_query(
    rt: &blocksuite_playground_doc::read::RichText,
    page_titles: &std::collections::BTreeMap<String, String>,
) -> String {
    resolve_rich_text_inner(rt, page_titles, false, ("Deleted doc", "Untitled"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::RichText;
    use std::collections::BTreeMap;
    use y_octo::{AHashMap, Any, TextDeltaOp, TextInsert};

    #[test]
    fn database_columns_use_registered_type_icons() {
        use ui_tokens::icons;

        for (kind, icon) in [
            ("title", icons::TITLE),
            ("rich-text", icons::TEXT),
            ("date", icons::DATE_TIME),
            ("created-time", icons::DATE_TIME),
            ("select", icons::SINGLE_SELECT),
            ("tags", icons::MULTI_SELECT),
            ("multi-select", icons::MULTI_SELECT),
            ("number", icons::NUMBER),
            ("checkbox", icons::CHECKBOX_CHECKED_LINEAR),
            ("progress", icons::PROGRESS),
            ("link", icons::LINK),
            ("image", icons::IMAGE),
            ("other", icons::INFORMATION),
        ] {
            assert_eq!(
                icons::icon_by_name(column_icon_name(kind)),
                Some(&icon),
                "column type {kind}"
            );
        }
    }

    #[test]
    fn resolve_rich_text_plain_expands_linked_page_references() {
        let mut ref_obj = AHashMap::default();
        ref_obj.insert("type".to_string(), Any::String("LinkedPage".to_string()));
        ref_obj.insert("pageId".to_string(), Any::String("doc-arch".to_string()));
        let mut fmt = BTreeMap::new();
        fmt.insert("reference".to_string(), Any::Object(Box::new(ref_obj)));
        let rt = RichText {
            plain: " ".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(fmt),
            }],
        };
        let titles = BTreeMap::from([("doc-arch".to_string(), "Architecture Spec".to_string())]);
        assert_eq!(resolve_rich_text_plain(&rt, &titles), "@Architecture Spec");
        assert_eq!(resolve_rich_text_plain(&rt, &BTreeMap::new()), "@Untitled");
        let other_titles = BTreeMap::from([("doc-other".to_string(), "Other".to_string())]);
        assert_eq!(resolve_rich_text_plain(&rt, &other_titles), "@Deleted page");
        assert_eq!(resolve_rich_text_query(&rt, &other_titles), "Deleted doc");

        let mut aliased = AHashMap::default();
        aliased.insert("type".to_string(), Any::String("LinkedPage".to_string()));
        aliased.insert("pageId".to_string(), Any::String("doc-gone".to_string()));
        aliased.insert("title".to_string(), Any::String("Pinned Alias".to_string()));
        let mut aliased_fmt = BTreeMap::new();
        aliased_fmt.insert("reference".to_string(), Any::Object(Box::new(aliased)));
        let aliased_rt = RichText {
            plain: " ".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(aliased_fmt),
            }],
        };
        assert_eq!(
            resolve_rich_text_plain(&aliased_rt, &other_titles),
            "@Pinned Alias"
        );
        assert_eq!(
            resolve_rich_text_query(&aliased_rt, &other_titles),
            "Pinned Alias"
        );
    }

    #[test]
    fn format_database_number_rounds_half_expand_across_all_nine_formats() {
        let cases = [
            ("number", 1200.25, Some(1), "1200.3", "-1200.3"),
            ("numberWithCommas", 1200.25, Some(1), "1,200.3", "-1,200.3"),
            ("percent", 0.1225, Some(1), "12.3%", "-12.3%"),
            ("currencyUSD", 1200.25, Some(1), "$1,200.3", "-$1,200.3"),
            (
                "currencyEUR",
                1200.25,
                Some(1),
                "\u{20AC}1,200.3",
                "-\u{20AC}1,200.3",
            ),
            (
                "currencyGBP",
                1200.25,
                Some(1),
                "\u{00A3}1,200.3",
                "-\u{00A3}1,200.3",
            ),
            (
                "currencyCNY",
                1200.25,
                Some(1),
                "\u{00A5}1,200.3",
                "-\u{00A5}1,200.3",
            ),
            (
                "currencyYen",
                1200.5,
                Some(0),
                "\u{00A5}1,201",
                "-\u{00A5}1,201",
            ),
            (
                "currencyINR",
                1200.25,
                Some(1),
                "\u{20B9}1,200.3",
                "-\u{20B9}1,200.3",
            ),
        ];
        for (format, value, decimals, expected_pos, expected_neg) in cases {
            assert_eq!(
                format_database_number(value, format, decimals),
                isolate_ltr(expected_pos),
                "positive halfExpand for {format}"
            );
            assert_eq!(
                format_database_number(-value, format, decimals),
                isolate_ltr(expected_neg),
                "negative halfExpand for {format}"
            );
        }
        // Carry propagation and exact decimal percent scaling (0.145 * 100 == 14.5 -> 15%).
        assert_eq!(
            format_database_number(999.95, "currencyUSD", Some(1)),
            isolate_ltr("$1,000.0")
        );
        assert_eq!(
            format_database_number(0.145, "percent", Some(0)),
            isolate_ltr("15%")
        );
        assert_eq!(
            format_database_number(-0.145, "percent", Some(0)),
            isolate_ltr("-15%")
        );
    }

    #[test]
    fn format_database_progress_and_created_time_match_v0275() {
        for (raw, expected_ratio, expected_complete, expected_label) in [
            (-5.0, 0.0_f32, false, "-5"),
            (-0.0, 0.0_f32, false, "0"),
            (0.0, 0.0_f32, false, "0"),
            (15.0, 0.15_f32, false, "15"),
            (80.0, 0.80_f32, false, "80"),
            (99.5, 0.995_f32, false, "99.5"),
            (100.0, 1.0_f32, true, "100"),
            (120.0, 1.0_f32, false, "120"),
        ] {
            let (ratio, is_complete, label) = format_database_progress(raw);
            assert_eq!(ratio, expected_ratio, "ratio for {raw}");
            assert_eq!(is_complete, expected_complete, "complete for {raw}");
            assert_eq!(label, isolate_ltr(expected_label), "label for {raw}");
        }

        // 2026-03-08 14:35:42 UTC and +09:00 offset; date column keeps yyyy/MM/dd.
        let ts_ms = 1_772_980_542_000_i64;
        assert_eq!(
            format_database_created_time(ts_ms, 0),
            isolate_ltr("2026-03-08 14:35:42")
        );
        assert_eq!(
            format_database_created_time(ts_ms, 540),
            isolate_ltr("2026-03-08 23:35:42")
        );
        assert_eq!(format_database_date(ts_ms, 0), isolate_ltr("2026/03/08"));
    }
}
