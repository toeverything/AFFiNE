//! Pure GroupBy evaluation for `affine:database` Table & Kanban views, aligned with
//! `0.27.5` `core/group-by/{define,trait,compare-date-keys}.ts` and `renderer/number-group.ts`.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
};

use blocksuite_playground_doc::{
    read::{DatabaseCellValue, DatabaseData, DatabaseGroupBy, DatabaseGroupProperty, DatabaseRow},
    schema::DatabaseCellSpec,
};

use crate::{block_flow::civil_from_days, i18n::Key};

use super::{GroupLabel, days_from_civil, local_day_index, query::row_cell_text_with_titles};

/// Canonical `0.27.5` key for the ungrouped bucket (`define.ts` / `groupProperties`).
pub const UNGROUPS_KEY: &str = "Ungroups";

const RELATIVE_ASC: [&str; 7] = [
    "last30",
    "last7",
    "yesterday",
    "today",
    "tomorrow",
    "next7",
    "next30",
];

/// One grouped bucket of rows (used by both Kanban lanes and grouped Table sections).
#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseGroupBucket {
    pub key: String,
    pub label: GroupLabel,
    pub color: Option<String>,
    /// Typed seed value to populate when creating or dropping a card into this group lane.
    pub seed_value: Option<DatabaseCellSpec>,
    pub rows: Vec<DatabaseRow>,
}

/// UTC epoch milliseconds of local calendar midnight `00:00:00.000` for `day_idx`
/// (`+startOfDay(new Date(v))` in `0.27.5` `define.ts`), matching ECMA-262 `UTC(t)` across
/// midnight spring-forward DST gaps (e.g. `America/Havana` `00:00 -> 01:00`) and fall-back overlaps.
fn local_midnight_utc_ms(day_idx: i64, offset_at_ms: &dyn Fn(i64) -> i32) -> i64 {
    let t = day_idx.saturating_mul(86_400_000);
    let g0 = t.saturating_sub(i64::from(offset_at_ms(t.saturating_sub(86_400_000))) * 60_000);
    let u_before =
        t.saturating_sub(i64::from(offset_at_ms(g0.saturating_sub(21_600_000))) * 60_000);
    let u_after = t.saturating_sub(i64::from(offset_at_ms(g0.saturating_add(21_600_000))) * 60_000);
    let before_exact = u_before.saturating_add(i64::from(offset_at_ms(u_before)) * 60_000) == t;
    let after_exact = u_after.saturating_add(i64::from(offset_at_ms(u_after)) * 60_000) == t;
    match (before_exact, after_exact) {
        (true, true) => u_before.min(u_after),
        (true, false) => u_before,
        (false, true) => u_after,
        (false, false) => u_before,
    }
}

fn format_base36_buf(mut n: u32, buf: &mut [u8; 8]) -> &str {
    if n == 0 {
        return "0";
    }
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut pos = buf.len();
    while n > 0 && pos > 0 {
        pos -= 1;
        if let Some(slot) = buf.get_mut(pos) {
            *slot = DIGITS.get((n % 36) as usize).copied().unwrap_or(b'0');
        }
        n /= 36;
    }
    buf.get(pos..)
        .and_then(|slice| std::str::from_utf8(slice).ok())
        .unwrap_or_default()
}

/// Streaming `@emotion/hash@0.9.2` MurmurHash2 over UTF-16 low bytes formatted into a stack
/// base-36 buffer with zero heap allocation.
fn emotion_hash_buf<'a>(s: &str, buf: &'a mut [u8; 8]) -> &'a str {
    const M: u32 = 0x5bd1_e995;
    let mut h: u32 = 0;
    let mut mix_word = |mut k: u32| {
        k = k.wrapping_mul(M);
        k ^= k >> 24;
        h = k.wrapping_mul(M) ^ h.wrapping_mul(M);
    };
    let finish_tail = |h: &mut u32, rem: &[u8]| {
        if let Some(&b2) = rem.get(2) {
            *h ^= u32::from(b2) << 16;
        }
        if let Some(&b1) = rem.get(1) {
            *h ^= u32::from(b1) << 8;
        }
        if let Some(&b0) = rem.first() {
            *h ^= u32::from(b0);
            *h = h.wrapping_mul(M);
        }
    };
    if s.is_ascii() {
        let (chunks, rem) = s.as_bytes().as_chunks::<4>();
        for &chunk in chunks {
            mix_word(u32::from_le_bytes(chunk));
        }
        finish_tail(&mut h, rem);
    } else {
        let mut block = [0u8; 4];
        let mut len = 0usize;
        for unit in s.encode_utf16() {
            if let Some(slot) = block.get_mut(len) {
                *slot = (unit & 0xff) as u8;
            }
            len += 1;
            if len == 4 {
                mix_word(u32::from_le_bytes(block));
                len = 0;
            }
        }
        finish_tail(&mut h, block.get(..len).unwrap_or(&[]));
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^= h >> 15;
    format_base36_buf(h, buf)
}

/// Exact `@emotion/hash@0.9.2` MurmurHash2 over UTF-16 low bytes formatted in base-36,
/// matching `0.27.5` `define.ts:226` `hash(v)` for string/rich-text group keys.
#[cfg(test)]
pub(crate) fn emotion_hash(s: &str) -> String {
    let mut buf = [0u8; 8];
    emotion_hash_buf(s, &mut buf).to_owned()
}

fn compare_date_keys(mode: &str, asc: bool, a: &str, b: &str) -> Ordering {
    let sort_numeric = |x: &str, y: &str| -> Option<Ordering> {
        let nx = x.parse::<f64>().ok().filter(|n| n.is_finite())?;
        let ny = y.parse::<f64>().ok().filter(|n| n.is_finite())?;
        let ord = nx.total_cmp(&ny);
        if ord == Ordering::Equal {
            None
        } else {
            Some(if asc { ord } else { ord.reverse() })
        }
    };
    if mode == "date-relative" {
        let idx = |k: &str| -> Option<usize> {
            let pos = RELATIVE_ASC.iter().position(|&r| r == k)?;
            Some(if asc {
                pos
            } else {
                RELATIVE_ASC.len() - 1 - pos
            })
        };
        match (idx(a), idx(b)) {
            (Some(ia), Some(ib)) if ia != ib => return ia.cmp(&ib),
            (Some(_), Some(_)) => {}
            (Some(_), None) => {
                return if asc {
                    Ordering::Greater
                } else {
                    Ordering::Less
                };
            }
            (None, Some(_)) => {
                return if asc {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            (None, None) => {}
        }
        if let Some(ord) = sort_numeric(a, b) {
            return ord;
        }
        return if asc { a.cmp(b) } else { b.cmp(a) };
    }
    sort_numeric(a, b).unwrap_or_else(|| if asc { a.cmp(b) } else { b.cmp(a) })
}

fn date_group_key_and_label(
    ts_ms: i64,
    group_name: &str,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> (String, GroupLabel) {
    let day_idx = local_day_index(ts_ms, offset_at_ms);
    let (y, m, d) = civil_from_days(day_idx);
    let month_bucket = |yr: i64, mo: u32| {
        let start_ms = local_midnight_utc_ms(days_from_civil(yr as i32, mo, 1), offset_at_ms);
        let label = GroupLabel::Month {
            year: yr,
            month: mo,
        };
        (start_ms.to_string(), label)
    };
    let fixed = |key: &str, label: Key| (key.to_string(), GroupLabel::Fixed(label));
    match group_name {
        "date-year" => {
            let start_ms = local_midnight_utc_ms(days_from_civil(y as i32, 1, 1), offset_at_ms);
            (start_ms.to_string(), GroupLabel::Text(format!("{y:04}")))
        }
        "date-day" => {
            let start_ms = local_midnight_utc_ms(day_idx, offset_at_ms);
            let label = GroupLabel::Day {
                year: y,
                month: m,
                day: d,
            };
            (start_ms.to_string(), label)
        }
        "date-week-sun" | "date-week-mon" => {
            // 1970-01-01 was Thursday (4); 0 = Sun .. 6 = Sat.
            let weekday = (day_idx + 4).rem_euclid(7);
            let offset = if group_name == "date-week-mon" {
                (weekday + 6).rem_euclid(7)
            } else {
                weekday
            };
            let start_day = day_idx - offset;
            let end_day = start_day + 6;
            let (sy, sm, sd) = civil_from_days(start_day);
            let (ey, em, ed) = civil_from_days(end_day);
            let start_ms = local_midnight_utc_ms(start_day, offset_at_ms);
            let label = GroupLabel::Week {
                start: (sy, sm, sd),
                end: (ey, em, ed),
            };
            (start_ms.to_string(), label)
        }
        "date-relative" => {
            let today_idx = local_day_index(now_ms, offset_at_ms);
            match day_idx - today_idx {
                0 => fixed("today", Key::EditorDatabaseGroupToday),
                1 => fixed("tomorrow", Key::EditorDatabaseGroupTomorrow),
                -1 => fixed("yesterday", Key::EditorDatabaseGroupYesterday),
                2..=7 => fixed("next7", Key::EditorDatabaseGroupNext7Days),
                8..=30 => fixed("next30", Key::EditorDatabaseGroupNext30Days),
                -7..=-2 => fixed("last7", Key::EditorDatabaseGroupLast7Days),
                -30..=-8 => fixed("last30", Key::EditorDatabaseGroupLast30Days),
                _ => month_bucket(y, m),
            }
        }
        _ => month_bucket(y, m),
    }
}

fn number_group_key_and_label(v: f64) -> (String, GroupLabel) {
    let bucket = (v / 10.0).floor() as i64;
    let key = format!("g:{bucket}");
    let label = if bucket >= 10 {
        ">= 100".to_string()
    } else {
        let low = bucket.saturating_mul(10);
        format!("{low} - {}", low.saturating_add(9))
    };
    (key, GroupLabel::Text(label))
}

#[cfg(test)]
pub(crate) fn group_database_rows(
    rows: &[DatabaseRow],
    group_by: &DatabaseGroupBy,
    group_properties: &[DatabaseGroupProperty],
    data: &DatabaseData,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> Vec<DatabaseGroupBucket> {
    group_database_rows_with_titles(
        rows,
        group_by,
        group_properties,
        data,
        now_ms,
        offset_at_ms,
        &BTreeMap::new(),
    )
}

/// Group keys in the order they were first seen, each with its place in that order.
#[derive(Default)]
struct FirstSeenKeys(HashMap<String, usize>);

impl FirstSeenKeys {
    fn note(&mut self, key: &str) {
        if !self.0.contains_key(key) {
            self.0.insert(key.to_string(), self.0.len());
        }
    }

    fn rank(&self, key: &str) -> Option<usize> {
        self.0.get(key).copied()
    }

    fn into_ordered(self) -> Vec<String> {
        let mut keys = vec![String::new(); self.0.len()];
        for (key, rank) in self.0 {
            keys[rank] = key;
        }
        keys
    }
}

fn push_bucket_row(
    bucket_rows: &mut HashMap<String, Vec<usize>>,
    key_meta: &mut HashMap<String, (GroupLabel, Option<String>)>,
    default_keys: &mut FirstSeenKeys,
    key: &str,
    row_idx: usize,
) {
    if let Some(bucket) = bucket_rows.get_mut(key) {
        bucket.push(row_idx);
        return;
    }
    if !key_meta.contains_key(key) {
        let owned = key.to_owned();
        key_meta.insert(owned.clone(), (GroupLabel::Text(owned), None));
    }
    default_keys.note(key);
    bucket_rows.insert(key.to_owned(), vec![row_idx]);
}

fn push_bucket_row_owned(
    bucket_rows: &mut HashMap<String, Vec<usize>>,
    key_meta: &mut HashMap<String, (GroupLabel, Option<String>)>,
    default_keys: &mut FirstSeenKeys,
    key: String,
    label: GroupLabel,
    row_idx: usize,
) {
    if let Some(bucket) = bucket_rows.get_mut(&key) {
        bucket.push(row_idx);
        return;
    }
    key_meta.entry(key.clone()).or_insert((label, None));
    default_keys.note(&key);
    bucket_rows.insert(key, vec![row_idx]);
}

fn is_date_group_column(col_type: &str, group_by_name: &str) -> bool {
    matches!(col_type, "date" | "created-time") || group_by_name.starts_with("date")
}

fn date_group_timestamp(
    col_type: &str,
    row: &DatabaseRow,
    cell: Option<&DatabaseCellValue>,
) -> Option<i64> {
    if col_type == "created-time" {
        row.created_at
            .or_else(|| cell.and_then(DatabaseCellValue::as_i64))
    } else {
        cell.and_then(DatabaseCellValue::as_i64)
    }
}

/// Group rows into ordered buckets, expanding `@reference` chips via `page_titles`.
pub fn group_database_rows_with_titles(
    rows: &[DatabaseRow],
    group_by: &DatabaseGroupBy,
    group_properties: &[DatabaseGroupProperty],
    data: &DatabaseData,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
) -> Vec<DatabaseGroupBucket> {
    let col = data.columns.iter().find(|c| c.id == group_by.column_id);
    let col_name = col.map(|c| c.name.clone()).filter(|name| !name.is_empty());
    let col_type = col.map_or(group_by.name.as_str(), |c| c.column_type.as_str());
    let default_hide_empty = !matches!(col_type, "select" | "multi-select");
    let hide_empty = group_by.hide_empty.unwrap_or(default_hide_empty);

    let mut key_meta: HashMap<String, (GroupLabel, Option<String>)> = HashMap::with_capacity(8);
    let mut default_keys = FirstSeenKeys::default();
    let no_value = GroupLabel::Ungrouped(col_name);
    key_meta.insert(UNGROUPS_KEY.to_string(), (no_value, None));

    // `0.27.5` `define.ts`: every non-boolean matcher seeds `defaultKeys` with `[ungroups, ...]`.
    if col_type != "checkbox" {
        default_keys.note(UNGROUPS_KEY);
    }

    if matches!(col_type, "select" | "multi-select")
        && let Some(col) = col
    {
        for opt in col.select_options() {
            default_keys.note(&opt.id);
            key_meta.insert(opt.id, (GroupLabel::Text(opt.value), Some(opt.color)));
        }
    } else if col_type == "checkbox" {
        default_keys.note("true");
        default_keys.note("false");
        key_meta.insert(
            "true".to_string(),
            (
                GroupLabel::Fixed(Key::EditorDatabaseGroupChecked),
                Some("var(--affine-tag-green)".into()),
            ),
        );
        key_meta.insert(
            "false".to_string(),
            (
                GroupLabel::Fixed(Key::EditorDatabaseGroupUnchecked),
                Some("var(--affine-tag-gray)".into()),
            ),
        );
    }

    let is_date = is_date_group_column(col_type, &group_by.name);
    let is_number = col_type == "number" || group_by.name == "number";

    let mut bucket_rows: HashMap<String, Vec<usize>> =
        HashMap::with_capacity(rows.len().clamp(8, 32));
    for (row_idx, row) in rows.iter().enumerate() {
        let cell = data.cell(&row.row_id, &group_by.column_id);
        match (col_type, cell) {
            ("multi-select", Some(DatabaseCellValue::MultiSelect(items))) => {
                if items.is_empty() {
                    push_bucket_row(
                        &mut bucket_rows,
                        &mut key_meta,
                        &mut default_keys,
                        UNGROUPS_KEY,
                        row_idx,
                    );
                } else {
                    for key in items {
                        push_bucket_row(
                            &mut bucket_rows,
                            &mut key_meta,
                            &mut default_keys,
                            key.as_str(),
                            row_idx,
                        );
                    }
                }
            }
            ("multi-select", Some(DatabaseCellValue::Text(s))) if !s.is_empty() => {
                push_bucket_row(
                    &mut bucket_rows,
                    &mut key_meta,
                    &mut default_keys,
                    s.as_str(),
                    row_idx,
                );
            }
            ("multi-select", Some(DatabaseCellValue::Json(serde_json::Value::Array(items)))) => {
                let mut pushed = false;
                for item in items {
                    if let Some(key) = item.as_str() {
                        push_bucket_row(
                            &mut bucket_rows,
                            &mut key_meta,
                            &mut default_keys,
                            key,
                            row_idx,
                        );
                        pushed = true;
                    }
                }
                if !pushed {
                    push_bucket_row(
                        &mut bucket_rows,
                        &mut key_meta,
                        &mut default_keys,
                        UNGROUPS_KEY,
                        row_idx,
                    );
                }
            }
            ("multi-select", _) => {
                push_bucket_row(
                    &mut bucket_rows,
                    &mut key_meta,
                    &mut default_keys,
                    UNGROUPS_KEY,
                    row_idx,
                );
            }
            ("select", Some(DatabaseCellValue::Text(id))) if !id.is_empty() => {
                push_bucket_row(
                    &mut bucket_rows,
                    &mut key_meta,
                    &mut default_keys,
                    id.as_str(),
                    row_idx,
                );
            }
            ("checkbox", Some(val)) => {
                let key = if val.as_bool().unwrap_or(false) {
                    "true"
                } else {
                    "false"
                };
                push_bucket_row(
                    &mut bucket_rows,
                    &mut key_meta,
                    &mut default_keys,
                    key,
                    row_idx,
                );
            }
            ("checkbox", None) => {
                push_bucket_row(
                    &mut bucket_rows,
                    &mut key_meta,
                    &mut default_keys,
                    "false",
                    row_idx,
                );
            }
            (_, cell) if is_date => {
                if let Some(ts) = date_group_timestamp(col_type, row, cell) {
                    let (k, label) =
                        date_group_key_and_label(ts, &group_by.name, now_ms, offset_at_ms);
                    push_bucket_row_owned(
                        &mut bucket_rows,
                        &mut key_meta,
                        &mut default_keys,
                        k,
                        label,
                        row_idx,
                    );
                } else {
                    push_bucket_row(
                        &mut bucket_rows,
                        &mut key_meta,
                        &mut default_keys,
                        UNGROUPS_KEY,
                        row_idx,
                    );
                }
            }
            (_, Some(val)) if is_number => {
                if let Some(n) = val.as_f64() {
                    let (k, label) = number_group_key_and_label(n);
                    push_bucket_row_owned(
                        &mut bucket_rows,
                        &mut key_meta,
                        &mut default_keys,
                        k,
                        label,
                        row_idx,
                    );
                } else {
                    push_bucket_row(
                        &mut bucket_rows,
                        &mut key_meta,
                        &mut default_keys,
                        UNGROUPS_KEY,
                        row_idx,
                    );
                }
            }
            (_, Some(val)) if !val.is_empty() => {
                let label = row_cell_text_with_titles(data, row, &group_by.column_id, page_titles);
                if label.is_empty() {
                    push_bucket_row(
                        &mut bucket_rows,
                        &mut key_meta,
                        &mut default_keys,
                        UNGROUPS_KEY,
                        row_idx,
                    );
                } else {
                    let mut hash_buf = [0u8; 8];
                    let k = emotion_hash_buf(&label, &mut hash_buf);
                    if let Some(bucket) = bucket_rows.get_mut(k) {
                        bucket.push(row_idx);
                    } else {
                        push_bucket_row_owned(
                            &mut bucket_rows,
                            &mut key_meta,
                            &mut default_keys,
                            k.to_owned(),
                            GroupLabel::Text(label),
                            row_idx,
                        );
                    }
                }
            }
            _ => {
                push_bucket_row(
                    &mut bucket_rows,
                    &mut key_meta,
                    &mut default_keys,
                    UNGROUPS_KEY,
                    row_idx,
                );
            }
        }
    }

    let sort_asc = group_by.sort.as_deref() != Some("desc");
    let ordered_keys: Vec<String> = if is_date {
        // `0.27.5` `trait.ts:96-98`: Date groups sort chronologically via `compareDateKeys`
        // (`Ungroups` last on ascending), ignoring manual `groupProperties` key order while
        // still honoring `groupProperties[].hide` and `manuallyCardSort` below.
        let mut keys = default_keys.into_ordered();
        keys.sort_by(|a, b| compare_date_keys(&group_by.name, sort_asc, a, b));
        keys
    } else {
        // Manually ordered keys come first, each once, then the others as first seen.
        let mut placed = vec![false; default_keys.0.len()];
        let mut order = Vec::with_capacity(placed.len());
        for property in group_properties {
            if let Some(rank) = default_keys.rank(&property.key)
                && !std::mem::replace(&mut placed[rank], true)
            {
                order.push(rank);
            }
        }
        order.extend((0..placed.len()).filter(|&rank| !placed[rank]));
        let mut by_rank = default_keys.into_ordered();
        let mut keys: Vec<String> = order
            .into_iter()
            .map(|rank| std::mem::take(&mut by_rank[rank]))
            .collect();
        if !sort_asc {
            keys.reverse();
        }
        keys
    };

    let mut properties: HashMap<&str, &DatabaseGroupProperty> =
        HashMap::with_capacity(group_properties.len());
    for property in group_properties {
        properties.entry(property.key.as_str()).or_insert(property);
    }
    let mut buckets = Vec::new();
    for key in ordered_keys {
        let gp = properties.get(key.as_str()).copied();
        if gp.is_some_and(|p| p.hide) {
            continue;
        }
        let mut row_indices = bucket_rows.remove(&key).unwrap_or_default();
        if hide_empty && row_indices.is_empty() {
            continue;
        }
        if let Some(gp) = gp
            && row_indices.len() > 1
            && !gp.manually_card_sort.is_empty()
        {
            // The first place of a card id in the manual order ranks the card. Cards
            // without a place keep their order behind the ranked ones.
            let mut ranks: HashMap<&str, usize> =
                HashMap::with_capacity(gp.manually_card_sort.len());
            for (rank, id) in gp.manually_card_sort.iter().enumerate() {
                ranks.entry(id.as_str()).or_insert(rank);
            }
            row_indices.sort_by_cached_key(|&idx| {
                ranks
                    .get(rows[idx].row_id.as_str())
                    .copied()
                    .unwrap_or(usize::MAX)
            });
        }
        let group_rows = row_indices
            .into_iter()
            .map(|idx| rows[idx].clone())
            .collect();
        let (label, color) = key_meta
            .remove(&key)
            .unwrap_or_else(|| (GroupLabel::Text(key.clone()), None));
        let seed_value = if key == UNGROUPS_KEY {
            None
        } else {
            match col_type {
                "created-time" => None,
                "select" => Some(DatabaseCellSpec::Text(key.clone())),
                "multi-select" => Some(DatabaseCellSpec::MultiSelect(vec![key.clone()])),
                "checkbox" => Some(DatabaseCellSpec::Bool(key == "true")),
                _ if is_date => {
                    let today_idx = local_day_index(now_ms, offset_at_ms);
                    match key.as_str() {
                        "today" => Some(DatabaseCellSpec::Integer(local_midnight_utc_ms(
                            today_idx,
                            offset_at_ms,
                        ))),
                        "tomorrow" => Some(DatabaseCellSpec::Integer(local_midnight_utc_ms(
                            today_idx + 1,
                            offset_at_ms,
                        ))),
                        "yesterday" => Some(DatabaseCellSpec::Integer(local_midnight_utc_ms(
                            today_idx - 1,
                            offset_at_ms,
                        ))),
                        "next7" => Some(DatabaseCellSpec::Integer(local_midnight_utc_ms(
                            today_idx + 2,
                            offset_at_ms,
                        ))),
                        "next30" => Some(DatabaseCellSpec::Integer(local_midnight_utc_ms(
                            today_idx + 8,
                            offset_at_ms,
                        ))),
                        "last7" => Some(DatabaseCellSpec::Integer(local_midnight_utc_ms(
                            today_idx - 2,
                            offset_at_ms,
                        ))),
                        "last30" => Some(DatabaseCellSpec::Integer(local_midnight_utc_ms(
                            today_idx - 8,
                            offset_at_ms,
                        ))),
                        _ => key.parse::<i64>().ok().map(DatabaseCellSpec::Integer),
                    }
                }
                _ if is_number => key
                    .strip_prefix("g:")
                    .and_then(|s| s.parse::<i64>().ok())
                    .map(|b| DatabaseCellSpec::Number((b.saturating_mul(10)) as f64)),
                "rich-text" => label
                    .cell_text()
                    .map(|text| DatabaseCellSpec::RichText(text.to_owned())),
                _ => label
                    .cell_text()
                    .map(|text| DatabaseCellSpec::Text(text.to_owned())),
            }
        };
        buckets.push(DatabaseGroupBucket {
            key,
            label,
            color,
            seed_value,
            rows: group_rows,
        });
    }
    buckets
}

#[cfg(test)]
mod tests {
    use crate::i18n::Locale;

    use super::*;
    use blocksuite_playground_doc::read::{DatabaseColumn, RichText};
    use serde_json::json;

    fn make_row(id: &str) -> DatabaseRow {
        DatabaseRow {
            row_id: id.into(),
            title: RichText {
                plain: id.into(),
                delta: vec![],
            },
            created_at: None,
        }
    }

    /// Bucket keys with their row ids as the linear scans over the key and card orders
    /// produced them, for multi-select cells.
    fn linear_scan_buckets(
        options: &[String],
        cells: &[(String, Vec<String>)],
        properties: &[DatabaseGroupProperty],
        descending: bool,
        hide_empty: bool,
    ) -> Vec<(String, Vec<String>)> {
        let mut default_keys = vec![UNGROUPS_KEY.to_string()];
        for option in options {
            if !default_keys.contains(option) {
                default_keys.push(option.clone());
            }
        }
        let mut bucket_rows: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (row_id, list) in cells {
            let keys = if list.is_empty() {
                vec![UNGROUPS_KEY.to_string()]
            } else {
                list.clone()
            };
            for key in keys {
                if !default_keys.contains(&key) {
                    default_keys.push(key.clone());
                }
                bucket_rows.entry(key).or_default().push(row_id.clone());
            }
        }
        let mut keys: Vec<String> = Vec::new();
        for property in properties {
            if default_keys.contains(&property.key) && !keys.contains(&property.key) {
                keys.push(property.key.clone());
            }
        }
        for key in default_keys {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        if descending {
            keys.reverse();
        }
        let mut buckets = Vec::new();
        for key in keys {
            let property = properties.iter().find(|p| p.key == key);
            if property.is_some_and(|p| p.hide) {
                continue;
            }
            let mut rows = bucket_rows.remove(&key).unwrap_or_default();
            if hide_empty && rows.is_empty() {
                continue;
            }
            if let Some(property) = property
                && !property.manually_card_sort.is_empty()
            {
                rows.sort_by_key(|row_id| {
                    property
                        .manually_card_sort
                        .iter()
                        .position(|id| id == row_id)
                        .unwrap_or(usize::MAX)
                });
            }
            buckets.push((key, rows));
        }
        buckets
    }

    #[test]
    fn manual_group_and_card_orders_match_linear_scans_across_seeded_databases() {
        let mut seed = 0x51CE_3A00_D0C5_EED5_u64;
        let mut next = |bound: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % bound
        };
        for trial in 0..96 {
            let key_count = 1 + next(12);
            // Option ids and cell keys overlap in part, and the empty string is a key too.
            let key = |n: usize| {
                if n == 0 {
                    String::new()
                } else {
                    format!("k{n}")
                }
            };
            let options: Vec<String> = (0..next(key_count + 1)).map(|_| key(next(8))).collect();
            let rows: Vec<DatabaseRow> =
                (0..next(40)).map(|i| make_row(&format!("r{i}"))).collect();
            let row_cells: Vec<(String, Vec<String>)> = rows
                .iter()
                .map(|row| {
                    let list = (0..next(4)).map(|_| key(next(key_count + 2))).collect();
                    (row.row_id.clone(), list)
                })
                .collect();
            let properties: Vec<DatabaseGroupProperty> = (0..next(key_count + 4))
                .map(|_| DatabaseGroupProperty {
                    key: if next(6) == 0 {
                        UNGROUPS_KEY.to_string()
                    } else {
                        key(next(key_count + 3))
                    },
                    hide: next(5) == 0,
                    // Repeated and unknown card ids: the first place of an id ranks it.
                    manually_card_sort: (0..next(30)).map(|_| format!("r{}", next(48))).collect(),
                })
                .collect();
            let (descending, hide_empty) = (next(2) == 0, next(2) == 0);

            let data = DatabaseData {
                title: RichText::default(),
                columns: vec![DatabaseColumn {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({"options": options
                        .iter()
                        .map(|id| json!({"id": id, "value": id, "color": "gray"}))
                        .collect::<Vec<_>>()}),
                }],
                views: vec![],
                cells: row_cells
                    .iter()
                    .filter(|(_, list)| !list.is_empty())
                    .map(|(row_id, list)| {
                        (
                            (row_id.clone(), "col-tags".to_string()),
                            DatabaseCellValue::MultiSelect(list.clone()),
                        )
                    })
                    .collect(),
                rows: rows.clone(),
            };
            let group_by = DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-tags".into(),
                name: "multi-select".into(),
                hide_empty: Some(hide_empty),
                sort: descending.then(|| "desc".to_string()),
            };
            let actual: Vec<(String, Vec<String>)> =
                group_database_rows(&rows, &group_by, &properties, &data, 0, &|_| 0)
                    .into_iter()
                    .map(|bucket| {
                        let ids = bucket.rows.into_iter().map(|row| row.row_id).collect();
                        (bucket.key, ids)
                    })
                    .collect();
            let expected =
                linear_scan_buckets(&options, &row_cells, &properties, descending, hide_empty);
            assert_eq!(actual, expected, "seeded trial {trial}");
        }
    }

    #[test]
    fn ungroups_key_defaults_first_and_respects_hide_true() {
        let rows = vec![make_row("r1"), make_row("r2")];
        let mut cells = BTreeMap::new();
        cells.insert(
            ("r1".into(), "col-status".into()),
            DatabaseCellValue::Text("opt-todo".into()),
        );
        // r2 has no status -> Ungroups
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "col-status".into(),
                column_type: "select".into(),
                name: "Status".into(),
                data: json!({"options": [
                    {"id": "opt-todo", "value": "Todo", "color": "gray"},
                    {"id": "opt-done", "value": "Done", "color": "green"}
                ]}),
            }],
            views: vec![],
            cells,
            rows: rows.clone(),
        };
        let gb = DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "col-status".into(),
            name: "select".into(),
            hide_empty: Some(false),
            sort: None,
        };
        let buckets = group_database_rows(&rows, &gb, &[], &data, 0, &|_| 0);
        let keys: Vec<&str> = buckets.iter().map(|b| b.key.as_str()).collect();
        assert_eq!(keys, vec!["Ungroups", "opt-todo", "opt-done"]);

        // Hiding "Ungroups" via groupProperties removes that lane.
        let hidden = group_database_rows(
            &rows,
            &gb,
            &[DatabaseGroupProperty {
                key: "Ungroups".into(),
                hide: true,
                manually_card_sort: vec![],
            }],
            &data,
            0,
            &|_| 0,
        );
        let hidden_keys: Vec<&str> = hidden.iter().map(|b| b.key.as_str()).collect();
        assert_eq!(hidden_keys, vec!["opt-todo", "opt-done"]);
    }

    #[test]
    fn date_month_and_number_group_titles_match_0275() {
        let rows = vec![make_row("r1"), make_row("r2"), make_row("r3")];
        let mut cells = BTreeMap::new();
        // 2026-03-10T12:00:00Z and 2026-03-11T12:00:00Z -> both "Mar 2026"
        cells.insert(
            ("r1".into(), "col-date".into()),
            DatabaseCellValue::Integer(1_773_144_000_000),
        );
        cells.insert(
            ("r2".into(), "col-date".into()),
            DatabaseCellValue::Integer(1_773_230_400_000),
        );
        cells.insert(
            ("r1".into(), "col-num".into()),
            DatabaseCellValue::Number(5.0),
        );
        cells.insert(
            ("r2".into(), "col-num".into()),
            DatabaseCellValue::Number(120.0),
        );
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![
                DatabaseColumn {
                    id: "col-date".into(),
                    column_type: "date".into(),
                    name: "Due".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-num".into(),
                    column_type: "number".into(),
                    name: "Score".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells,
            rows: rows.clone(),
        };

        let date_buckets = group_database_rows(
            &rows,
            &DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-date".into(),
                name: "date-month".into(),
                hide_empty: Some(true),
                sort: None,
            },
            &[],
            &data,
            0,
            &|_| 0,
        );
        let mar = date_buckets
            .iter()
            .find(|b| b.label.text(Locale::En) == "Mar 2026")
            .expect("Mar 2026 bucket");
        assert_eq!(mar.rows.len(), 2);
        assert!(
            date_buckets
                .iter()
                .any(|b| b.key == "Ungroups" && b.rows.len() == 1)
        );

        let num_buckets = group_database_rows(
            &rows,
            &DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-num".into(),
                name: "number".into(),
                hide_empty: Some(true),
                sort: None,
            },
            &[],
            &data,
            0,
            &|_| 0,
        );
        let labels: Vec<String> = num_buckets
            .iter()
            .map(|b| b.label.text(Locale::En).into_owned())
            .collect();
        for expected in ["0 - 9", ">= 100", "No Score"] {
            assert!(labels.iter().any(|l| l == expected), "got {labels:?}");
        }

        // Exact `@emotion/hash@0.9.2` vectors for string group keys.
        for (input, expected) in [
            ("", "0"),
            ("a", "acqbnw"),
            ("abc", "1pgwlfu"),
            ("Alpha", "15hms44"),
            ("Hello World", "1lxg7gt"),
            ("日本語", "bypxjo"),
        ] {
            assert_eq!(emotion_hash(input), expected, "emotion_hash({input:?})");
        }

        // Exact `0.27.5` `define.ts` local-midnight UTC ms & `next7` keys + chronological sort:
        // NYC (`-300` min) 2026-01-05 15:00Z (`1767625200000`) -> local midnight `1767589200000`.
        let nyc_rows = vec![
            make_row("r-may"),
            make_row("r-jan5"),
            make_row("r-jan8"),
            make_row("r-empty"),
        ];
        let mut nyc_cells = BTreeMap::new();
        nyc_cells.insert(
            ("r-jan5".into(), "col-date".into()),
            DatabaseCellValue::Integer(1_767_625_200_000),
        );
        nyc_cells.insert(
            ("r-jan8".into(), "col-date".into()),
            DatabaseCellValue::Integer(1_767_884_400_000),
        );
        nyc_cells.insert(
            ("r-may".into(), "col-date".into()),
            DatabaseCellValue::Integer(1_779_282_000_000),
        );
        let nyc_data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "col-date".into(),
                column_type: "date".into(),
                name: "Due".into(),
                data: json!({}),
            }],
            views: vec![],
            cells: nyc_cells,
            rows: nyc_rows.clone(),
        };
        let nyc_tz = |ms: i64| if ms >= 1_772_953_200_000 { -240 } else { -300 };
        let day_buckets = group_database_rows(
            &nyc_rows,
            &DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-date".into(),
                name: "date-day".into(),
                hide_empty: Some(true),
                sort: None,
            },
            &[DatabaseGroupProperty {
                key: "1767589200000".into(),
                hide: true,
                manually_card_sort: vec![],
            }],
            &nyc_data,
            1_767_625_200_000,
            &nyc_tz,
        );
        let day_keys: Vec<&str> = day_buckets.iter().map(|b| b.key.as_str()).collect();
        // `1767589200000` (NYC Jan 5 EST) hidden by Web key; Jan 8 EST (`1767848400000`) sorts
        // before May 20 EDT (`1779249600000`), and Ungroups sorts last!
        assert_eq!(day_keys, vec!["1767848400000", "1779249600000", "Ungroups"]);

        let rel_buckets = group_database_rows(
            &nyc_rows,
            &DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-date".into(),
                name: "date-relative".into(),
                hide_empty: Some(true),
                sort: None,
            },
            &[DatabaseGroupProperty {
                key: "next7".into(),
                hide: true,
                manually_card_sort: vec![],
            }],
            &nyc_data,
            1_767_625_200_000,
            &nyc_tz,
        );
        let rel_keys: Vec<&str> = rel_buckets.iter().map(|b| b.key.as_str()).collect();
        assert!(
            !rel_keys.contains(&"next7"),
            "Web hidden `next7` must stay hidden: {rel_keys:?}"
        );
        assert!(rel_keys.contains(&"today"));

        let rel_all_buckets = group_database_rows(
            &nyc_rows,
            &DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-date".into(),
                name: "date-relative".into(),
                hide_empty: Some(true),
                sort: None,
            },
            &[],
            &nyc_data,
            1_767_625_200_000,
            &nyc_tz,
        );
        let next7 = rel_all_buckets
            .iter()
            .find(|b| b.key == "next7")
            .expect("next7 bucket must exist");
        let Some(DatabaseCellSpec::Integer(next7_seed)) = next7.seed_value else {
            panic!(
                "next7 must carry an Integer seed_value, got {:?}",
                next7.seed_value
            );
        };
        assert_eq!(
            date_group_key_and_label(next7_seed, "date-relative", 1_767_625_200_000, &nyc_tz).0,
            "next7",
            "next7 seed_value must classify back into the next7 bucket"
        );

        // Midnight spring-forward DST jump (`America/Havana` 2026-03-08 00:00 -> 01:00 at
        // `1772946000000` UTC): key must match Web `startOfDay` (`"1772946000000"`), not 23:00 CST.
        let havana_tz = |ms: i64| {
            if (1_772_946_000_000..1_793_509_200_000).contains(&ms) {
                -240
            } else {
                -300
            }
        };
        let (havana_key, havana_label) =
            date_group_key_and_label(1_772_982_000_000, "date-day", 1_772_982_000_000, &havana_tz);
        assert_eq!(
            (havana_key.as_str(), havana_label.text(Locale::En).as_ref()),
            ("1772946000000", "Mar 8 2026")
        );
        let (havana_fall_key, _) =
            date_group_key_and_label(1_793_550_000_000, "date-day", 1_793_550_000_000, &havana_tz);
        assert_eq!(havana_fall_key, "1793505600000");
    }

    #[test]
    fn json_array_non_string_and_mixed_cells_fall_back_without_dropping_rows() {
        let rows = vec![
            make_row("r-non-str"),
            make_row("r-mixed"),
            make_row("r-empty"),
        ];
        let mut cells = BTreeMap::new();
        cells.insert(
            ("r-non-str".into(), "col-tags".into()),
            DatabaseCellValue::Json(json!([null, 123, true])),
        );
        cells.insert(
            ("r-mixed".into(), "col-tags".into()),
            DatabaseCellValue::Json(json!([null, "opt-a", 456, "opt-b"])),
        );
        cells.insert(
            ("r-empty".into(), "col-tags".into()),
            DatabaseCellValue::Json(json!([])),
        );
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "col-tags".into(),
                column_type: "multi-select".into(),
                name: "Tags".into(),
                data: json!({"options": [
                    {"id": "opt-a", "value": "A", "color": "blue"},
                    {"id": "opt-b", "value": "B", "color": "green"}
                ]}),
            }],
            views: vec![],
            cells,
            rows: rows.clone(),
        };
        let gb = DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "col-tags".into(),
            name: "multi-select".into(),
            hide_empty: Some(false),
            sort: None,
        };
        let buckets = group_database_rows(&rows, &gb, &[], &data, 0, &|_| 0);
        let actual: Vec<(&str, Vec<&str>)> = buckets
            .iter()
            .map(|b| {
                (
                    b.key.as_str(),
                    b.rows.iter().map(|r| r.row_id.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            actual,
            vec![
                (UNGROUPS_KEY, vec!["r-non-str", "r-empty"]),
                ("opt-a", vec!["r-mixed"]),
                ("opt-b", vec!["r-mixed"]),
            ]
        );
    }

    #[test]
    fn multi_select_empty_and_multi_tag_bucket_order() {
        let rows = vec![make_row("r1"), make_row("r2"), make_row("r3")];
        let mut cells = BTreeMap::new();
        cells.insert(
            ("r1".into(), "col-tags".into()),
            DatabaseCellValue::MultiSelect(vec![]),
        );
        cells.insert(
            ("r2".into(), "col-tags".into()),
            DatabaseCellValue::MultiSelect(vec!["tag-b".into(), "tag-a".into()]),
        );
        cells.insert(
            ("r3".into(), "col-tags".into()),
            DatabaseCellValue::MultiSelect(vec!["tag-a".into()]),
        );
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "col-tags".into(),
                column_type: "multi-select".into(),
                name: "Tags".into(),
                data: json!({"options": [
                    {"id": "tag-a", "value": "Alpha", "color": "blue"},
                    {"id": "tag-b", "value": "Beta", "color": "green"}
                ]}),
            }],
            views: vec![],
            cells,
            rows: rows.clone(),
        };
        let gb = DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "col-tags".into(),
            name: "multi-select".into(),
            hide_empty: Some(false),
            sort: None,
        };
        let buckets = group_database_rows(&rows, &gb, &[], &data, 0, &|_| 0);
        let actual: Vec<(&str, Vec<&str>)> = buckets
            .iter()
            .map(|b| {
                (
                    b.key.as_str(),
                    b.rows.iter().map(|r| r.row_id.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            actual,
            vec![
                (UNGROUPS_KEY, vec!["r1"]),
                ("tag-a", vec!["r2", "r3"]),
                ("tag-b", vec!["r2"]),
            ]
        );
    }

    /// Reference implementation matching the pre-optimization per-row `Vec<String>` + `BTreeMap`
    /// logic, used to verify bit-for-bit parity across 500 rows and all column types.
    fn reference_group_database_rows(
        rows: &[DatabaseRow],
        group_by: &DatabaseGroupBy,
        group_properties: &[DatabaseGroupProperty],
        data: &DatabaseData,
        now_ms: i64,
        offset_at_ms: &dyn Fn(i64) -> i32,
        page_titles: &BTreeMap<String, String>,
    ) -> Vec<DatabaseGroupBucket> {
        let col = data.columns.iter().find(|c| c.id == group_by.column_id);
        let col_name = col.map(|c| c.name.clone()).filter(|name| !name.is_empty());
        let col_type = col.map_or(group_by.name.as_str(), |c| c.column_type.as_str());
        let default_hide_empty = !matches!(col_type, "select" | "multi-select");
        let hide_empty = group_by.hide_empty.unwrap_or(default_hide_empty);

        let mut key_meta: BTreeMap<String, (GroupLabel, Option<String>)> = BTreeMap::new();
        let mut default_keys = FirstSeenKeys::default();
        let no_value_key = UNGROUPS_KEY.to_string();
        key_meta.insert(
            no_value_key.clone(),
            (GroupLabel::Ungrouped(col_name), None),
        );
        if col_type != "checkbox" {
            default_keys.note(&no_value_key);
        }
        if matches!(col_type, "select" | "multi-select")
            && let Some(col) = col
        {
            for opt in col.select_options() {
                default_keys.note(&opt.id);
                key_meta.insert(opt.id, (GroupLabel::Text(opt.value), Some(opt.color)));
            }
        } else if col_type == "checkbox" {
            default_keys.note("true");
            default_keys.note("false");
            key_meta.insert(
                "true".to_string(),
                (
                    GroupLabel::Fixed(Key::EditorDatabaseGroupChecked),
                    Some("var(--affine-tag-green)".into()),
                ),
            );
            key_meta.insert(
                "false".to_string(),
                (
                    GroupLabel::Fixed(Key::EditorDatabaseGroupUnchecked),
                    Some("var(--affine-tag-gray)".into()),
                ),
            );
        }

        let is_date = is_date_group_column(col_type, &group_by.name);
        let is_number = col_type == "number" || group_by.name == "number";
        let mut bucket_rows: BTreeMap<String, Vec<DatabaseRow>> = BTreeMap::new();
        for row in rows {
            let cell = data.cell(&row.row_id, &group_by.column_id);
            let keys: Vec<String> = match (col_type, cell) {
                ("select", Some(DatabaseCellValue::Text(id))) if !id.is_empty() => vec![id.clone()],
                ("multi-select", Some(val)) => {
                    let list = val.as_string_list();
                    if list.is_empty() {
                        vec![no_value_key.clone()]
                    } else {
                        list
                    }
                }
                ("checkbox", Some(val)) => {
                    let checked = val.as_bool().unwrap_or(false);
                    vec![if checked { "true" } else { "false" }.to_string()]
                }
                ("checkbox", None) => vec!["false".to_string()],
                (_, cell) if is_date => {
                    if let Some(ts) = date_group_timestamp(col_type, row, cell) {
                        let (k, label) =
                            date_group_key_and_label(ts, &group_by.name, now_ms, offset_at_ms);
                        key_meta.entry(k.clone()).or_insert_with(|| (label, None));
                        default_keys.note(&k);
                        vec![k]
                    } else {
                        vec![no_value_key.clone()]
                    }
                }
                (_, Some(val)) if is_number => {
                    if let Some(n) = val.as_f64() {
                        let (k, label) = number_group_key_and_label(n);
                        key_meta.entry(k.clone()).or_insert_with(|| (label, None));
                        default_keys.note(&k);
                        vec![k]
                    } else {
                        vec![no_value_key.clone()]
                    }
                }
                (_, Some(val)) if !val.is_empty() => {
                    let label =
                        row_cell_text_with_titles(data, row, &group_by.column_id, page_titles);
                    if label.is_empty() {
                        vec![no_value_key.clone()]
                    } else {
                        let k = emotion_hash(&label);
                        key_meta
                            .entry(k.clone())
                            .or_insert_with(|| (GroupLabel::Text(label.clone()), None));
                        default_keys.note(&k);
                        vec![k]
                    }
                }
                _ => vec![no_value_key.clone()],
            };
            for key in keys {
                if !key_meta.contains_key(&key) {
                    key_meta.insert(key.clone(), (GroupLabel::Text(key.clone()), None));
                }
                default_keys.note(&key);
                bucket_rows.entry(key).or_default().push(row.clone());
            }
        }

        let sort_asc = group_by.sort.as_deref() != Some("desc");
        let ordered_keys: Vec<String> = if is_date {
            let mut keys = default_keys.into_ordered();
            keys.sort_by(|a, b| compare_date_keys(&group_by.name, sort_asc, a, b));
            keys
        } else {
            let mut placed = vec![false; default_keys.0.len()];
            let mut order = Vec::with_capacity(placed.len());
            for property in group_properties {
                if let Some(rank) = default_keys.rank(&property.key)
                    && !std::mem::replace(&mut placed[rank], true)
                {
                    order.push(rank);
                }
            }
            order.extend((0..placed.len()).filter(|&rank| !placed[rank]));
            let mut by_rank = default_keys.into_ordered();
            let mut keys: Vec<String> = order
                .into_iter()
                .map(|rank| std::mem::take(&mut by_rank[rank]))
                .collect();
            if !sort_asc {
                keys.reverse();
            }
            keys
        };
        let mut properties: HashMap<&str, &DatabaseGroupProperty> =
            HashMap::with_capacity(group_properties.len());
        for property in group_properties {
            properties.entry(property.key.as_str()).or_insert(property);
        }
        let mut buckets = Vec::new();
        for key in ordered_keys {
            let gp = properties.get(key.as_str()).copied();
            if gp.is_some_and(|p| p.hide) {
                continue;
            }
            let mut group_rows = bucket_rows.remove(&key).unwrap_or_default();
            if hide_empty && group_rows.is_empty() {
                continue;
            }
            if let Some(gp) = gp
                && group_rows.len() > 1
                && !gp.manually_card_sort.is_empty()
            {
                let mut ranks: HashMap<&str, usize> =
                    HashMap::with_capacity(gp.manually_card_sort.len());
                for (rank, id) in gp.manually_card_sort.iter().enumerate() {
                    ranks.entry(id.as_str()).or_insert(rank);
                }
                group_rows.sort_by_cached_key(|r| {
                    ranks.get(r.row_id.as_str()).copied().unwrap_or(usize::MAX)
                });
            }
            let (label, color) = key_meta
                .get(&key)
                .cloned()
                .unwrap_or_else(|| (GroupLabel::Text(key.clone()), None));
            let seed_value = if key == UNGROUPS_KEY {
                None
            } else {
                match col_type {
                    "created-time" => None,
                    "select" => Some(DatabaseCellSpec::Text(key.clone())),
                    "multi-select" => Some(DatabaseCellSpec::MultiSelect(vec![key.clone()])),
                    "checkbox" => Some(DatabaseCellSpec::Bool(key == "true")),
                    _ if is_number => key
                        .strip_prefix("g:")
                        .and_then(|s| s.parse::<i64>().ok())
                        .map(|b| DatabaseCellSpec::Number((b.saturating_mul(10)) as f64)),
                    "rich-text" => label
                        .cell_text()
                        .map(|text| DatabaseCellSpec::RichText(text.to_owned())),
                    _ => label
                        .cell_text()
                        .map(|text| DatabaseCellSpec::Text(text.to_owned())),
                }
            };
            buckets.push(DatabaseGroupBucket {
                key,
                label,
                color,
                seed_value,
                rows: group_rows,
            });
        }
        buckets
    }

    #[test]
    fn created_time_date_month_groups_by_row_created_at_with_none_seed_value() {
        let mut r_jan = make_row("r-jan");
        r_jan.created_at = Some(1_768_478_400_000); // 2026-01-15 UTC
        let r_none = make_row("r-none");
        let rows = vec![r_jan.clone(), r_none];
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "col-created".into(),
                column_type: "created-time".into(),
                name: "Created Time".into(),
                data: json!({}),
            }],
            views: vec![],
            cells: BTreeMap::new(),
            rows: rows.clone(),
        };
        let gb = DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "col-created".into(),
            name: "date-month".into(),
            hide_empty: Some(true),
            sort: None,
        };
        let utc_tz = |_: i64| 0;
        let buckets = group_database_rows(&rows, &gb, &[], &data, 1_768_478_400_000, &utc_tz);
        let month_bucket = buckets
            .iter()
            .find(|b| b.rows.iter().any(|r| r.row_id == "r-jan"))
            .expect("created-time row must bucket into month group");
        assert_eq!(month_bucket.key, "1767225600000");
        assert_eq!(month_bucket.label.text(Locale::En).as_ref(), "Jan 2026");
        assert!(
            month_bucket.seed_value.is_none(),
            "created-time bucket must not emit seed_value: {:?}",
            month_bucket.seed_value
        );
        assert!(
            buckets
                .iter()
                .any(|b| b.key == UNGROUPS_KEY && b.rows.iter().any(|r| r.row_id == "r-none"))
        );
        let ref_buckets = reference_group_database_rows(
            &rows,
            &gb,
            &[],
            &data,
            1_768_478_400_000,
            &utc_tz,
            &BTreeMap::new(),
        );
        let ref_month = ref_buckets
            .iter()
            .find(|b| b.key == month_bucket.key)
            .expect("reference grouping path must also bucket created-time by row.created_at");
        assert!(ref_month.seed_value.is_none());
    }

    #[test]
    fn five_hundred_rows_across_column_types_match_baseline_reference() {
        let rows: Vec<DatabaseRow> = (0..500).map(|i| make_row(&format!("row-{i}"))).collect();
        let mut cells = BTreeMap::new();
        for i in 0..500 {
            let row_id = format!("row-{i}");
            if i % 7 != 0 {
                cells.insert(
                    (row_id.clone(), "c-sel".into()),
                    DatabaseCellValue::Text(format!("opt-{}", i % 5)),
                );
            }
            let ms_val = match i % 5 {
                0 => DatabaseCellValue::MultiSelect(vec![]),
                1 => DatabaseCellValue::MultiSelect(vec!["tag-1".into(), "tag-2".into()]),
                2 => DatabaseCellValue::Json(json!([null, 42])),
                3 => DatabaseCellValue::Json(json!(["tag-2", null, "tag-3"])),
                _ => DatabaseCellValue::Text("tag-4".into()),
            };
            cells.insert((row_id.clone(), "c-ms".into()), ms_val);
            if i % 6 != 0 {
                cells.insert(
                    (row_id.clone(), "c-txt".into()),
                    DatabaseCellValue::Text(format!("Group {}", i % 12)),
                );
            }
            if i % 4 != 0 {
                cells.insert(
                    (row_id.clone(), "c-num".into()),
                    DatabaseCellValue::Number(((i % 15) * 10) as f64),
                );
            }
            if i % 3 != 0 {
                cells.insert(
                    (row_id.clone(), "c-chk".into()),
                    DatabaseCellValue::Bool(i % 2 == 0),
                );
            }
        }
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![
                DatabaseColumn {
                    id: "c-sel".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({"options": [
                        {"id": "opt-0", "value": "Zero", "color": "gray"},
                        {"id": "opt-1", "value": "One", "color": "blue"},
                        {"id": "opt-2", "value": "Two", "color": "green"}
                    ]}),
                },
                DatabaseColumn {
                    id: "c-ms".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({"options": [
                        {"id": "tag-1", "value": "T1", "color": "blue"},
                        {"id": "tag-2", "value": "T2", "color": "green"}
                    ]}),
                },
                DatabaseColumn {
                    id: "c-txt".into(),
                    column_type: "rich-text".into(),
                    name: "Text".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "c-num".into(),
                    column_type: "number".into(),
                    name: "Score".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "c-chk".into(),
                    column_type: "checkbox".into(),
                    name: "Done".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells,
            rows: rows.clone(),
        };
        let props = vec![DatabaseGroupProperty {
            key: "opt-2".into(),
            hide: false,
            manually_card_sort: vec!["row-12".into(), "row-2".into()],
        }];
        let titles = BTreeMap::new();
        for (col_id, col_type) in [
            ("c-sel", "select"),
            ("c-ms", "multi-select"),
            ("c-txt", "rich-text"),
            ("c-num", "number"),
            ("c-chk", "checkbox"),
        ] {
            let gb = DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: col_id.into(),
                name: col_type.into(),
                hide_empty: None,
                sort: None,
            };
            let actual =
                group_database_rows_with_titles(&rows, &gb, &props, &data, 0, &|_| 0, &titles);
            let expected =
                reference_group_database_rows(&rows, &gb, &props, &data, 0, &|_| 0, &titles);
            assert_eq!(actual, expected, "mismatch for {col_id} ({col_type})");
        }
    }

    #[test]
    fn streaming_emotion_hash_matches_reference_across_ascii_cjk_emoji_and_zero() {
        fn reference_emotion_hash(s: &str) -> String {
            const M: u32 = 0x5bd1_e995;
            let units: Vec<u8> = s.encode_utf16().map(|u| (u & 0xff) as u8).collect();
            let mut h: u32 = 0;
            let mut chunks = units.chunks_exact(4);
            for chunk in &mut chunks {
                let mut k = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                k = k.wrapping_mul(M);
                k ^= k >> 24;
                h = k.wrapping_mul(M) ^ h.wrapping_mul(M);
            }
            let rem = chunks.remainder();
            if !rem.is_empty() {
                if rem.len() >= 3 {
                    h ^= u32::from(rem[2]) << 16;
                }
                if rem.len() >= 2 {
                    h ^= u32::from(rem[1]) << 8;
                }
                h ^= u32::from(rem[0]);
                h = h.wrapping_mul(M);
            }
            h ^= h >> 13;
            h = h.wrapping_mul(M);
            h ^= h >> 15;
            if h == 0 {
                return "0".to_string();
            }
            const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
            let mut buf = Vec::with_capacity(8);
            let mut n = h;
            while n > 0 {
                buf.push(DIGITS[(n % 36) as usize]);
                n /= 36;
            }
            buf.reverse();
            String::from_utf8(buf).unwrap_or_default()
        }

        let mut buf = [0u8; 8];
        for (value, expected) in [
            (0u32, "0"),
            (1, "1"),
            (35, "z"),
            (36, "10"),
            (u32::MAX, "1z141z3"),
        ] {
            assert_eq!(
                format_base36_buf(value, &mut buf),
                expected,
                "base36({value})"
            );
        }

        let ascii_lengths: Vec<String> = (1..=16)
            .map(|len| "abcdefghijklmnop"[..len].to_owned())
            .collect();
        let non_ascii = [
            "",
            "日",
            "日本",
            "日本語",
            "中文分组测试",
            "Alpha日本語123",
            "🚀",
            "a🚀",
            "ab🚀",
            "abc🚀",
            "abcd🚀",
            "🚀b",
            "🚀bc",
            "🎉🔥✨",
            "👨‍👩‍👧‍👦",
            "👍🏽",
        ];
        for input in ascii_lengths
            .iter()
            .map(String::as_str)
            .chain(non_ascii.iter().copied())
        {
            let expected = reference_emotion_hash(input);
            assert_eq!(
                emotion_hash_buf(input, &mut buf),
                expected,
                "emotion_hash_buf({input:?})"
            );
            assert_eq!(emotion_hash(input), expected, "emotion_hash({input:?})");
        }
    }
}
