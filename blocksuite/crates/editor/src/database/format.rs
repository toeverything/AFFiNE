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

/// Format the `number` cell `value` with the `format` and `decimal` settings of its column
/// `data`, as every view shows it.
pub fn format_number_cell(value: f64, data: &serde_json::Value) -> String {
    let format = data
        .get("format")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("number");
    let decimals = data
        .get("decimal")
        .and_then(serde_json::Value::as_u64)
        .map(|d| d as usize);
    format_database_number(value, format, decimals)
}

/// Format a numeric database cell matching `0.27.5` `property-presets/number/utils/formatter.ts`,
/// wrapped in `BidiIsolation::LtrIsolate`.
pub fn format_database_number(value: f64, format: &str, decimals: Option<usize>) -> String {
    if !value.is_finite() {
        return String::new();
    }
    let negative = value.is_sign_negative() && value != 0.0;
    let abs = value.abs();
    let (prefix, suffix, scaled, use_commas, default_decimals) = match format {
        "numberWithCommas" => ("", "", abs, true, None),
        "percent" => ("", "%", abs * 100.0, false, Some(0)),
        "currencyUSD" => ("$", "", abs, true, Some(2)),
        "currencyEUR" => ("\u{20AC}", "", abs, true, Some(2)),
        "currencyGBP" => ("\u{00A3}", "", abs, true, Some(2)),
        "currencyCNY" => ("\u{00A5}", "", abs, true, Some(2)),
        "currencyYen" => ("\u{00A5}", "", abs, true, Some(0)),
        "currencyINR" => ("\u{20B9}", "", abs, true, Some(2)),
        _ => ("", "", abs, false, None),
    };
    let formatted_num = match decimals.or(default_decimals) {
        Some(d) => {
            let s = format!("{scaled:.d$}");
            if use_commas { insert_commas(&s) } else { s }
        }
        None => {
            let s = if (scaled.fract()).abs() < 1e-9 {
                format!("{scaled:.0}")
            } else {
                let raw = format!("{scaled:.4}");
                raw.trim_end_matches('0').trim_end_matches('.').to_string()
            };
            if use_commas { insert_commas(&s) } else { s }
        }
    };
    let sign = if negative { "-" } else { "" };
    isolate_ltr(&format!("{sign}{prefix}{formatted_num}{suffix}"))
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

/// Format a database `created-time` timestamp (UTC ms) in `yyyy/MM/dd HH:mm` at `offset_minutes`.
pub fn format_database_created_time(utc_ms: i64, offset_minutes: i32) -> String {
    let local_ms = utc_ms.saturating_add(i64::from(offset_minutes) * 60_000);
    let days = local_ms.div_euclid(86_400_000);
    let rem_ms = local_ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let hh = rem_ms / 3_600_000;
    let mm = (rem_ms % 3_600_000) / 60_000;
    isolate_ltr(&format!("{y:04}/{m:02}/{d:02} {hh:02}:{mm:02}"))
}

/// Clamp progress to `0..=100` and return `(ratio, isolated_label)`.
pub fn format_database_progress(raw: i64) -> (f32, String) {
    let clamped = raw.clamp(0, 100);
    (clamped as f32 / 100.0, isolate_ltr(&format!("{clamped}%")))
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
}
