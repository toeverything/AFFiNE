//! Calendar view authoring helpers for `affine:database`:
//! create a new row pre-populated with a day cell's local midnight timestamp, and reschedule
//! single-day or multi-day events across days while preserving duration.

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseCellValue, DatabaseData, DatabaseView},
    schema::DatabaseCellSpec,
    session::PageDocSession,
};

use crate::block_flow::{FlowRect, FormFactor, civil_from_days};

use super::{
    CalendarEntry, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseUiState,
    local_day_index,
    render::{DatabasePrim, DbRenderCtx},
    resolve_rich_text_plain,
};

/// Move the transient entry onto its destination before assigning its weekly slots.
pub(super) fn preview_event_range(
    entry: &mut CalendarEntry,
    target_day: i64,
    resize_end: Option<bool>,
    offset: &dyn Fn(i64) -> i32,
) -> std::ops::RangeInclusive<i64> {
    let start = entry.start_at_ms;
    let end = entry.end_at_ms.unwrap_or(start);
    let (a, b) = match resize_end {
        Some(true) => (start, timestamp_on_day(end, target_day, offset)),
        Some(false) => (timestamp_on_day(start, target_day, offset), end),
        None => move_event_times(start, end, target_day, offset),
    };
    entry.start_at_ms = a.min(b);
    entry.end_at_ms = Some(a.max(b));
    local_day_index(a.min(b), offset)..=local_day_index(a.max(b), offset)
}

pub(super) fn collect_calendar_entries(
    ctx: &DbRenderCtx<'_>,
    start_col_id: &str,
    end_col_id: Option<&str>,
) -> Vec<CalendarEntry> {
    ctx.rows
        .iter()
        .filter_map(|row| {
            let start_at = ctx
                .data
                .cells
                .get(&(row.row_id.clone(), start_col_id.to_string()))
                .and_then(DatabaseCellValue::as_i64)?;
            let end_at = end_col_id.and_then(|eid| {
                ctx.data
                    .cells
                    .get(&(row.row_id.clone(), eid.to_string()))
                    .and_then(DatabaseCellValue::as_i64)
                    .filter(|&e| e >= start_at)
            });
            let color = ctx
                .data
                .columns
                .iter()
                .find(|c| c.column_type == "select")
                .and_then(|c| {
                    let val = ctx
                        .data
                        .cells
                        .get(&(row.row_id.clone(), c.id.clone()))
                        .and_then(DatabaseCellValue::as_str)?;
                    c.select_options()
                        .into_iter()
                        .find(|o| o.id == val || o.value == val)
                        .map(|o| o.color)
                });
            let resolved_title = resolve_rich_text_plain(&row.title, ctx.page_titles);
            Some(CalendarEntry {
                id: format!("database:{}", row.row_id),
                row_id: row.row_id.clone(),
                title: if resolved_title.trim().is_empty() {
                    "Untitled".to_string()
                } else {
                    resolved_title
                },
                color,
                start_at_ms: start_at,
                end_at_ms: end_at,
                badges: calendar_badges(ctx, row),
            })
        })
        .collect()
}

fn calendar_badges(
    ctx: &DbRenderCtx<'_>,
    row: &blocksuite_playground_doc::read::DatabaseRow,
) -> Vec<(String, Option<String>)> {
    let mut badges = Vec::new();
    let Some(card) = &ctx.view.card else {
        return badges;
    };
    for id in &card.visible_property_ids {
        let Some(col) = ctx.data.columns.iter().find(|c| c.id == *id) else {
            continue;
        };
        let Some(value) = ctx
            .data
            .cells
            .get(&(row.row_id.clone(), id.clone()))
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        if matches!(col.column_type.as_str(), "select" | "multi-select") {
            let options = col.select_options();
            for id in value.as_string_list() {
                let option = options.iter().find(|o| o.id == id || o.value == id);
                badges.push(
                    option.map_or_else(|| (id, None), |o| (o.value.clone(), Some(o.color.clone()))),
                );
            }
        } else {
            let label = match col.column_type.as_str() {
                "progress" => value.as_i64().map(|v| super::format_database_progress(v).1),
                "checkbox" => value
                    .as_bool()
                    .map(|checked| format!("{} {}", if checked { "☑" } else { "□" }, col.name)),
                _ => Some(super::initial_cell_draft(
                    ctx.data,
                    row,
                    col,
                    ctx.offset_at_ms,
                )),
            };
            if let Some(label) = label.filter(|s| !s.is_empty()) {
                badges.push((label, None));
            }
        }
    }
    badges
}

/// Single authoritative resolver for a Calendar view's displayed `(year, month 1..=12)`,
/// shared by `render_calendar_view`, `layout_database_block`, and `PlaygroundView`.
pub fn resolve_calendar_display_month(
    view: &DatabaseView,
    data: &DatabaseData,
    ordered_rows: &[blocksuite_playground_doc::read::DatabaseRow],
    ui_state: &DatabaseUiState,
    form_factor: FormFactor,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> (i32, u32) {
    if let Some(month) = ui_state.calendar_month {
        return month;
    }
    let today_day = local_day_index(now_ms, offset_at_ms);
    let (today_y, today_m, _) = civil_from_days(today_day);
    if form_factor == FormFactor::Phone {
        return (today_y as i32, today_m);
    }
    let (start_col_id, _) = resolve_calendar_date_columns(view, data);
    if let Some(col_id) = start_col_id
        && let Some(first_ts) = ordered_rows.iter().find_map(|row| {
            data.cells
                .get(&(row.row_id.clone(), col_id.to_string()))
                .and_then(DatabaseCellValue::as_i64)
        })
    {
        let d = local_day_index(first_ts, offset_at_ms);
        let (ey, em, _) = civil_from_days(d);
        return (ey as i32, em);
    }
    (today_y as i32, today_m)
}

/// Render the desktop writable Calendar day-cell `+` button (shown visually on active/selected/today
/// day cells rather than cluttering all 35 cells) and drop-target hit regions.
pub(super) fn render_calendar_day_controls(
    ctx: &DbRenderCtx<'_>,
    cell_rect: FlowRect,
    day_index: i64,
    show_plus: bool,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if ctx.mobile_readonly {
        return;
    }
    let plus_x = if ctx.direction.is_rtl() {
        cell_rect.x + 4.0
    } else {
        cell_rect.right() - 22.0
    };
    let plus_rect = FlowRect::new(plus_x, cell_rect.y + 3.0, 18.0, 18.0);
    if show_plus {
        prims.push(DatabasePrim::Quad {
            rect: plus_rect,
            fill: Some(ctx.palette.brand.opacity(0.12)),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(plus_rect.x + 3.0, plus_rect.y + 3.0, 12.0, 12.0),
            icon: crate::theme::IconPaint::from_def(&ui_tokens::icons::PLUS),
            color: ctx.palette.brand,
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect: plus_rect,
            kind: DatabaseAuthoringHitKind::CalendarAddRowOnDay { day_index },
            scrolls_x: false,
        });
    }
    authoring_hits.push(DatabaseAuthoringHit {
        rect: cell_rect,
        kind: DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index },
        scrolls_x: false,
    });
}

/// Compute local midnight UTC epoch milliseconds for civil `day_index` using `offset_at_ms`.
pub fn day_index_to_local_midnight_ms(day_index: i64, offset_at_ms: &dyn Fn(i64) -> i32) -> i64 {
    local_wall_ms_to_utc_ms(day_index.saturating_mul(86_400_000), offset_at_ms)
}

pub(super) fn timestamp_on_day(ms: i64, day: i64, offset: &dyn Fn(i64) -> i32) -> i64 {
    let wall = ms.saturating_add(i64::from(offset(ms)) * 60_000);
    if wall.div_euclid(86_400_000) == day {
        return ms;
    }
    local_wall_ms_to_utc_ms(
        day.saturating_mul(86_400_000)
            .saturating_add(wall.rem_euclid(86_400_000)),
        offset,
    )
}

fn move_event_times(start: i64, end: i64, day: i64, offset: &dyn Fn(i64) -> i32) -> (i64, i64) {
    let duration_ms = end.saturating_sub(start);
    let moved_start = timestamp_on_day(start, day, offset);
    (moved_start, moved_start.saturating_add(duration_ms))
}

/// Convert local wall-clock epoch milliseconds (`day_index * 86_400_000 + time of day`) to a UTC
/// timestamp under `offset_at_ms`. A wall time that a spring-forward gap skips moves forward by
/// the gap, and a wall time that a fall-back overlap repeats resolves to its first occurrence.
pub(super) fn local_wall_ms_to_utc_ms(local_ms: i64, offset_at_ms: &dyn Fn(i64) -> i32) -> i64 {
    let with_offset_at = |utc_ms: i64| {
        local_ms.saturating_sub(i64::from(offset_at_ms(utc_ms)).saturating_mul(60_000))
    };
    let before = with_offset_at(local_ms.saturating_sub(86_400_000));
    let after = with_offset_at(local_ms.saturating_add(86_400_000));
    match (
        with_offset_at(before) == before,
        with_offset_at(after) == after,
    ) {
        (true, true) => before.min(after),
        (true, false) => before,
        (false, true) => after,
        (false, false) => before.max(after),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_calendar_event_chip(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    entry: &super::CalendarEntry,
    chip_tint_alpha: f32,
    radius: f32,
    draw_stripe: bool,
    text_pad_x: f32,
    drag_start_day: Option<i64>,
    hide_active_chip: &mut Option<(&str, Option<i64>)>,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<super::DatabaseHitTarget>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let accent = entry.color.as_deref().map_or(ctx.palette.brand, |c| {
        super::resolve_tag_accent(c, ctx.theme)
    });
    let is_preview = ctx
        .ui_state
        .authoring
        .calendar_drag
        .as_ref()
        .is_some_and(|drag| drag.row_id == entry.row_id);
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(if is_preview {
            ctx.palette.brand.opacity(0.10)
        } else {
            accent.opacity(chip_tint_alpha)
        }),
        border: None,
        radius,
        dashed: false,
    });
    if draw_stripe && !is_preview {
        let bar_x = if ctx.direction.is_rtl() {
            rect.right() - 3.0
        } else {
            rect.x
        };
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(bar_x, rect.y + 2.0, 3.0, rect.h - 4.0),
            fill: Some(accent),
            border: None,
            radius: 1.5,
            dashed: false,
        });
    }
    let align = if ctx.direction.is_rtl() {
        crate::block_flow::InlineAlign::Right
    } else {
        crate::block_flow::InlineAlign::Left
    };
    let should_hide_title = hide_active_chip.is_some_and(|(active_row, active_day)| {
        active_row == entry.row_id
            && drag_start_day.is_some()
            && active_day.is_none_or(|d| Some(d) == drag_start_day)
    });
    let mut badge_space = 0.0;
    for (label, color) in &entry.badges {
        let (bg, ink) = super::resolve_tag_color(color.as_deref().unwrap_or(""), ctx.theme);
        let style = crate::block_flow::InlineStyle::new(crate::theme::FONT_SANS, 11.0, 500.0, ink);
        let available = rect.w - 36.0 - badge_space;
        if available < 24.0 {
            break;
        }
        let (_, layout) = ctx.truncate_text(label, style, available - 10.0, 16.0);
        let width = (layout.content_width().ceil() + 10.0).min(available);
        let x = if ctx.direction.is_rtl() {
            rect.x + badge_space + 4.0
        } else {
            rect.right() - badge_space - width - 4.0
        };
        let pill = FlowRect::new(x, rect.y + (rect.h - 16.0) * 0.5, width, 16.0);
        prims.push(DatabasePrim::Quad {
            rect: pill,
            fill: Some(bg),
            border: None,
            radius: 5.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: x + 5.0,
            y: pill.y,
            layout,
            clip: Some(pill),
        });
        badge_space += width + 4.0;
    }
    if should_hide_title {
        *hide_active_chip = None;
    } else {
        prims.push(ctx.single_line_clipped(
            &entry.title,
            crate::block_flow::InlineStyle::new(
                crate::theme::FONT_SANS,
                crate::theme::TYPOGRAPHY.font_xs_px,
                500.0,
                ctx.palette.text_primary,
            ),
            rect.x
                + text_pad_x
                + if ctx.direction.is_rtl() {
                    badge_space
                } else {
                    0.0
                },
            rect.y,
            (rect.w - text_pad_x - 4.0 - badge_space).max(1.0),
            rect.h,
            align,
        ));
    }
    if ctx.mobile_readonly {
        hits.push(super::DatabaseHitTarget {
            rect,
            kind: super::DatabaseHitKind::OpenRecord {
                row_id: entry.row_id.clone(),
            },
            scrolls_x: false,
        });
    } else if let Some(day_index) = drag_start_day {
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::CalendarDragEventStart {
                row_id: entry.row_id.clone(),
                day_index,
            },
            scrolls_x: false,
        });
    }
}

/// Resolve `(start_column_id, end_column_id)` for a Calendar view.
pub fn resolve_calendar_date_columns<'a>(
    view: &'a DatabaseView,
    data: &'a DatabaseData,
) -> (Option<&'a str>, Option<&'a str>) {
    let start_col = view
        .date
        .as_ref()
        .and_then(|d| d.start_column_id.as_deref())
        .filter(|id| {
            data.columns
                .iter()
                .any(|c| c.id == *id && c.column_type == "date")
        });
    let end_col = view
        .date
        .as_ref()
        .and_then(|d| d.end_column_id.as_deref())
        .filter(|id| {
            data.columns
                .iter()
                .any(|c| c.id == *id && c.column_type == "date")
        });
    (start_col, end_col)
}

/// Create a new database row on Calendar `day_index` with its mapped `start_column_id`
/// pre-populated to that day's local midnight timestamp in one tracked undo step.
#[allow(clippy::too_many_arguments)]
pub fn create_calendar_row_on_day(
    page: &mut PageDocSession,
    block_id: &str,
    view: &DatabaseView,
    data: &DatabaseData,
    row_id: &str,
    title: &str,
    day_index: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<bool> {
    let (Some(start_col), _) = resolve_calendar_date_columns(view, data) else {
        return Ok(false);
    };
    let ts_ms = day_index_to_local_midnight_ms(day_index, offset_at_ms);
    let commit = page.add_database_row_capturing_with_cells(
        block_id,
        row_id,
        title,
        vec![(start_col.to_string(), DatabaseCellSpec::Integer(ts_ms))],
        now_ms,
    )?;
    Ok(commit.is_some())
}

/// Reschedule a Calendar row to `target_day_index`, preserving any multi-day `end_column_id`
/// duration in one tracked undo step.
#[allow(clippy::too_many_arguments)]
pub fn reschedule_calendar_row_to_day(
    page: &mut PageDocSession,
    block_id: &str,
    view: &DatabaseView,
    data: &DatabaseData,
    row_id: &str,
    target_day_index: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<bool> {
    let (Some(start_col), end_col) = resolve_calendar_date_columns(view, data) else {
        return Ok(false);
    };
    let old_start_ms = data
        .cells
        .get(&(row_id.to_string(), start_col.to_string()))
        .and_then(DatabaseCellValue::as_i64);
    let old_end = end_col.filter(|id| *id != start_col).and_then(|id| {
        data.cells
            .get(&(row_id.to_string(), id.to_string()))
            .and_then(DatabaseCellValue::as_i64)
    });
    let (new_start_ms, new_end_ms) = match (old_start_ms, old_end) {
        (Some(start), Some(end)) if end >= start => {
            let (a, b) = move_event_times(start, end, target_day_index, offset_at_ms);
            (a, Some(b))
        }
        (Some(start), _) => (
            timestamp_on_day(start, target_day_index, offset_at_ms),
            None,
        ),
        (None, _) => (
            day_index_to_local_midnight_ms(target_day_index, offset_at_ms),
            None,
        ),
    };
    let commit = page.reschedule_database_calendar_row(
        block_id,
        row_id,
        start_col,
        end_col,
        new_start_ms,
        new_end_ms,
        now_ms,
    )?;
    Ok(commit.is_some())
}

const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Format Calendar toolbar month title matching `calendar/pc/view.ts` (`month: 'long', year: 'numeric'`).
pub(crate) fn format_calendar_month_title(year: i32, month: u32) -> String {
    let idx = month.saturating_sub(1).min(11) as usize;
    format!("{} {year}", MONTH_NAMES[idx])
}

#[cfg(test)]
mod tests {
    use super::{
        day_index_to_local_midnight_ms, format_calendar_month_title, local_day_index,
        local_wall_ms_to_utc_ms,
    };

    #[test]
    fn day_index_to_local_midnight_preserves_day_across_sydney_dst_transitions() {
        // Australia/Sydney 2026-2027: AEDT (+660) from 2026-10-03T16:00Z until 2027-04-03T16:00Z,
        // AEST (+600) outside that window.
        let sydney = |utc_ms: i64| {
            if (1_791_043_200_000..1_806_768_000_000).contains(&utc_ms) {
                660
            } else {
                600
            }
        };
        let hour = 3_600_000_i64;
        // (civil day index, expected local midnight UTC ms)
        // 20729 = 2026-10-03 (AEST), 20730 = 2026-10-04 (spring-forward day), 20731 = 2026-10-05 (AEDT),
        // 20912 = 2027-04-04 (fall-back day).
        let cases = [
            (20_729_i64, 20_729 * 86_400_000 - 10 * hour),
            (20_730_i64, 20_730 * 86_400_000 - 10 * hour),
            (20_731_i64, 20_731 * 86_400_000 - 11 * hour),
            (20_912_i64, 20_912 * 86_400_000 - 11 * hour),
        ];
        for (day, want_utc) in cases {
            let utc = day_index_to_local_midnight_ms(day, &sydney);
            assert_eq!(utc, want_utc, "day={day}");
            assert_eq!(
                local_day_index(utc, &sydney),
                day,
                "local midnight must round-trip to civil day {day}"
            );
        }
    }

    fn event(start: i64, end: i64) -> super::CalendarEntry {
        super::CalendarEntry {
            id: "event".into(),
            row_id: "row".into(),
            title: "Release".into(),
            color: None,
            start_at_ms: start,
            end_at_ms: Some(end),
            badges: vec![],
        }
    }

    #[test]
    fn spring_forward_previews_place_moved_and_resized_events_on_their_civil_dates() {
        use crate::database::{create_calendar_month_layout, days_from_civil};
        let day = days_from_civil(2026, 10, 4);
        for (before, after, elapsed_minutes) in [(600, 660, 1380), (630, 660, 1410)] {
            let transition = day * 86_400_000 + (120 - i64::from(before)) * 60_000;
            let offset = |ms| if ms < transition { before } else { after };
            let start = day_index_to_local_midnight_ms(day, &offset);
            let end = day_index_to_local_midnight_ms(day + 1, &offset);
            assert_eq!(end - start, elapsed_minutes * 60_000);
            let saturday = day + 6;
            for (edge, target, delay, expected_days) in [
                (None, saturday, 0, vec![saturday]),
                (None, saturday, 3_600_000, vec![saturday, saturday + 1]),
                (Some(false), day, 0, vec![day, day + 1]),
                (Some(true), day + 1, 0, vec![day, day + 1]),
            ] {
                let mut entry = event(start + delay, end + delay);
                assert_eq!(
                    super::preview_event_range(&mut entry, target, edge, &offset),
                    expected_days[0]..=*expected_days.last().unwrap()
                );
                assert_eq!(entry.end_at_ms.unwrap() - entry.start_at_ms, end - start);
                let month = create_calendar_month_layout(2026, 10, &[entry], 0, &offset);
                let cells: Vec<_> = month
                    .weeks
                    .iter()
                    .flatten()
                    .filter(|day| day.segment_slots > 0 || !day.entries.is_empty())
                    .map(|day| day.day_index)
                    .collect();
                assert_eq!(cells, expected_days);
            }
        }
    }

    #[test]
    fn new_york_spring_forward_moves_preserve_duration_through_preview_reload_and_undo() {
        use super::{DatabaseCellSpec, PageDocSession, reschedule_calendar_row_to_day};
        use crate::database::days_from_civil;
        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        };
        use serde_json::json;

        let day = days_from_civil(2026, 3, 8);
        let utc_midnight = day * 86_400_000;
        let hour = 3_600_000;
        let offset = |ms| {
            if ms < utc_midnight + 7 * hour {
                -300
            } else {
                -240
            }
        };
        let db = DatabaseSpec {
            columns: ["start", "end"]
                .map(|id| DatabaseColumnSpec {
                    id: id.into(),
                    name: id.into(),
                    column_type: "date".into(),
                    data: json!({}),
                })
                .into(),
            views: vec![DatabaseViewSpec {
                id: "calendar".into(),
                name: "Calendar".into(),
                mode: "calendar".into(),
                raw: json!({"date": {"startColumnId": "start", "endColumnId": "end"}}),
            }],
            ..Default::default()
        };
        let mut page = PageDocSession::new("calendar", 7).unwrap();
        page.add_block("db", BlockSpec::Database(db), None, None, 1)
            .unwrap();
        let read_db = |page: &PageDocSession| {
            let snapshot = page.read_page_snapshot().unwrap();
            let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
                panic!("expected calendar database")
            };
            data.clone()
        };
        // UTC minutes after midnight on March 7 and March 8; New York skips 02:00 on March 8.
        for (row, start_min, duration_ms, moved_min) in [
            ("01:30–03:00", 390, 5_400_000, 390),
            ("02:30–03:30", 450, 3_600_000, 450),
            ("01:30–03:30", 390, 7_200_000, 390),
        ] {
            let start = utc_midnight - 86_400_000 + start_min * 60_000;
            let end = start + duration_ms;
            let moved = utc_midnight + moved_min * 60_000;
            page.add_database_row_with_cells(
                "db",
                row,
                row,
                vec![
                    ("start".into(), DatabaseCellSpec::Integer(start)),
                    ("end".into(), DatabaseCellSpec::Integer(end)),
                ],
                2,
            )
            .unwrap();
            let read_times = |page: &PageDocSession| {
                let data = read_db(page);
                ["start", "end"].map(|id| data.cells[&(row.into(), id.into())].as_i64().unwrap())
            };
            let mut preview = event(start, end);
            assert_eq!(
                super::preview_event_range(&mut preview, day, None, &offset),
                day..=day
            );
            let preview_times = [preview.start_at_ms, preview.end_at_ms.unwrap()];
            assert_eq!(preview_times, [moved, moved + duration_ms], "{row}");
            let data = read_db(&page);
            assert!(
                reschedule_calendar_row_to_day(
                    &mut page,
                    "db",
                    &data.views[0],
                    &data,
                    row,
                    day,
                    &offset,
                    1_000,
                )
                .unwrap()
            );
            let mut reopened = PageDocSession::new("calendar", 8).unwrap();
            reopened
                .apply_remote_update_v1(&page.encode_update_v1().unwrap())
                .unwrap();
            assert_eq!(read_times(&reopened), preview_times, "{row}");
            assert!(page.undo().unwrap().is_some());
            assert_eq!(read_times(&page), [start, end], "{row}");
        }
    }

    #[test]
    fn timed_events_keep_each_wall_time_across_spring_forward() {
        let day = 20_730_i64;
        let day_ms = 86_400_000;
        for before in [600, 630] {
            let after = 660;
            let transition = day * day_ms + (120 - i64::from(before)) * 60_000;
            let offset = |ms| if ms < transition { before } else { after };
            let wall_start = (day - 1) * day_ms + 9 * 3_600_000 + 12_345;
            let wall_end = wall_start + 5_400_000;
            let slide = |wall| wall + day_ms - i64::from(after) * 60_000;
            assert_eq!(
                super::move_event_times(
                    wall_start - i64::from(before) * 60_000,
                    wall_end - i64::from(before) * 60_000,
                    day,
                    &offset,
                ),
                (slide(wall_start), slide(wall_end))
            );
        }
    }

    #[test]
    fn local_wall_time_resolves_new_york_dst_gap_forward_and_overlap_to_first_occurrence() {
        // America/New_York 2026: EDT (-240) from 2026-03-08T07:00Z until 2026-11-01T06:00Z.
        let ny = |utc_ms: i64| {
            if (1_772_953_200_000..1_793_512_800_000).contains(&utc_ms) {
                -240
            } else {
                -300
            }
        };
        let hour = 3_600_000_i64;
        let (mar8, nov1) = (20_520 * 86_400_000_i64, 20_758 * 86_400_000_i64);
        // (local wall time, expected UTC)
        let cases = [
            (mar8 + hour, mar8 + 6 * hour), // 01:00 EST before the gap
            (mar8 + 2 * hour + hour / 2, mar8 + 7 * hour + hour / 2), // 02:30 skipped -> 03:30 EDT
            (mar8 + 9 * hour + hour / 2, mar8 + 13 * hour + hour / 2), // 09:30 EDT
            (nov1 + hour + hour / 2, nov1 + 5 * hour + hour / 2), // 01:30 repeated -> first (EDT)
            (nov1 + 9 * hour + hour / 2, nov1 + 14 * hour + hour / 2), // 09:30 EST
        ];
        for (local, want) in cases {
            assert_eq!(local_wall_ms_to_utc_ms(local, &ny), want, "local={local}");
        }
    }

    #[test]
    fn calendar_month_title_uses_natural_english_month_names() {
        for (year, month, expected) in [
            (2026, 1, "January 2026"),
            (2026, 3, "March 2026"),
            (2026, 9, "September 2026"),
            (2026, 12, "December 2026"),
        ] {
            assert_eq!(format_calendar_month_title(year, month), expected);
        }
    }
}
