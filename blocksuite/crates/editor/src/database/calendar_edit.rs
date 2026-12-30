//! Calendar view authoring helpers for `affine:database`:
//! create a new row pre-populated with a day cell's local midnight timestamp, and reschedule
//! single-day or multi-day events across days while preserving duration.

use std::collections::HashMap;

use blocksuite_playground_doc::{
    DocResult,
    read::{
        DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseSelectOption, DatabaseView,
        DatabaseViewMode,
    },
    schema::DatabaseCellSpec,
    session::{PageDocSession, SelectionSnapshot},
};
use serde_json::Value;
use y_octo::SessionCommit;

use crate::{
    block_flow::{FlowRect, FormFactor, civil_from_days},
    i18n::{self, Key, Locale},
};

use super::{
    CalendarEntry, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseUiState,
    local_day_index,
    render::{DatabasePrim, DbRenderCtx},
    resolve_rich_text_display,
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

enum BadgeColKind<'a> {
    Select(HashMap<&'a str, (&'a str, &'a str)>),
    Progress,
    Checkbox(&'a str),
    Other(&'a DatabaseColumn),
}

struct BadgeColSpec<'a> {
    col_id: &'a str,
    kind: BadgeColKind<'a>,
}

fn build_select_lookup(options: &[DatabaseSelectOption]) -> HashMap<&str, (&str, &str)> {
    let mut map = HashMap::with_capacity(options.len() * 2);
    for opt in options {
        let val_color = (opt.value.as_str(), opt.color.as_str());
        map.entry(opt.id.as_str()).or_insert(val_color);
        map.entry(opt.value.as_str()).or_insert(val_color);
    }
    map
}

pub(super) fn collect_calendar_entries(
    ctx: &DbRenderCtx<'_>,
    start_col_id: &str,
    end_col_id: Option<&str>,
    visible_range: super::CalendarVisibleRange,
    is_phone: bool,
) -> Vec<CalendarEntry> {
    let extra_day = is_phone
        .then_some(ctx.ui_state.calendar_selected_day)
        .flatten();
    let drag_row_id = ctx
        .ui_state
        .authoring
        .calendar_drag
        .as_ref()
        .map(|d| d.row_id.as_str());
    let first_select_opts = ctx
        .data
        .columns
        .iter()
        .find(|c| c.column_type == "select")
        .map(|c| (c.id.as_str(), c.select_options()));
    let first_select_map = first_select_opts
        .as_ref()
        .map(|(col_id, opts)| (*col_id, build_select_lookup(opts)));

    let badge_raw: Vec<(&DatabaseColumn, Option<Vec<DatabaseSelectOption>>)> =
        ctx.view.card.as_ref().map_or_else(Vec::new, |card| {
            card.visible_property_ids
                .iter()
                .filter_map(|id| {
                    let col = ctx.data.columns.iter().find(|c| c.id == *id)?;
                    let opts = matches!(col.column_type.as_str(), "select" | "multi-select")
                        .then(|| col.select_options());
                    Some((col, opts))
                })
                .collect()
        });
    let badge_specs: Vec<BadgeColSpec<'_>> = badge_raw
        .iter()
        .map(|(col, opts)| BadgeColSpec {
            col_id: col.id.as_str(),
            kind: match opts.as_deref() {
                Some(opts) => BadgeColKind::Select(build_select_lookup(opts)),
                None => match col.column_type.as_str() {
                    "progress" => BadgeColKind::Progress,
                    "checkbox" => BadgeColKind::Checkbox(col.name.as_str()),
                    _ => BadgeColKind::Other(col),
                },
            },
        })
        .collect();

    ctx.rows
        .iter()
        .filter_map(|row| {
            let start_at = ctx
                .data
                .cell(&row.row_id, start_col_id)
                .and_then(DatabaseCellValue::as_i64)?;
            let end_at = end_col_id.and_then(|eid| {
                ctx.data
                    .cell(&row.row_id, eid)
                    .and_then(DatabaseCellValue::as_i64)
                    .filter(|&e| e >= start_at)
            });
            let start_day = local_day_index(start_at, ctx.offset_at_ms);
            let end_day = end_at.map_or(start_day, |e| {
                local_day_index(e, ctx.offset_at_ms).max(start_day)
            });
            let in_visible = end_day >= visible_range.from_day && start_day <= visible_range.to_day;
            let matches_extra = extra_day.is_some_and(|d| d >= start_day && d <= end_day);
            let matches_drag = drag_row_id == Some(row.row_id.as_str());
            if !in_visible && !matches_extra && !matches_drag {
                return None;
            }

            let color = first_select_map.as_ref().and_then(|(col_id, map)| {
                let val = ctx
                    .data
                    .cell(&row.row_id, col_id)
                    .and_then(DatabaseCellValue::as_str)?;
                map.get(val).map(|&(_, c)| c.to_string())
            });
            let resolved_title = resolve_rich_text_display(&row.title, ctx.page_titles, ctx.locale);
            Some(CalendarEntry {
                id: format!("database:{}", row.row_id),
                row_id: row.row_id.clone(),
                title: if resolved_title.trim().is_empty() {
                    Key::EditorCommonUntitled.t(ctx.locale).to_string()
                } else {
                    resolved_title
                },
                color,
                start_at_ms: start_at,
                end_at_ms: end_at,
                badges: calendar_badges(ctx, row, &badge_specs),
            })
        })
        .collect()
}

fn calendar_badges(
    ctx: &DbRenderCtx<'_>,
    row: &blocksuite_playground_doc::read::DatabaseRow,
    badge_specs: &[BadgeColSpec<'_>],
) -> Vec<(String, Option<String>)> {
    let mut badges = Vec::new();
    for spec in badge_specs {
        let Some(value) = ctx
            .data
            .cell(&row.row_id, spec.col_id)
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        match &spec.kind {
            BadgeColKind::Select(map) => {
                let push_opt = |key: &str, out: &mut Vec<(String, Option<String>)>| {
                    if let Some(&(val, color)) = map.get(key) {
                        out.push((val.to_string(), Some(color.to_string())));
                    } else {
                        out.push((key.to_string(), None));
                    }
                };
                match value {
                    DatabaseCellValue::MultiSelect(items) => {
                        for key in items {
                            push_opt(key, &mut badges);
                        }
                    }
                    DatabaseCellValue::Text(s) if !s.is_empty() => {
                        push_opt(s, &mut badges);
                    }
                    DatabaseCellValue::Json(serde_json::Value::Array(items)) => {
                        for item in items {
                            if let Some(key) = item.as_str() {
                                push_opt(key, &mut badges);
                            }
                        }
                    }
                    _ => {}
                }
            }
            BadgeColKind::Progress => {
                if let Some(v) = value.as_f64() {
                    let label = super::format_database_progress(v).2;
                    if !label.is_empty() {
                        badges.push((label, None));
                    }
                }
            }
            BadgeColKind::Checkbox(col_name) => {
                if let Some(checked) = value.as_bool() {
                    badges.push((
                        format!("{} {}", if checked { "☑" } else { "□" }, col_name),
                        None,
                    ));
                }
            }
            BadgeColKind::Other(col) => {
                let label = super::initial_cell_draft(ctx.data, row, col, ctx.offset_at_ms);
                if !label.is_empty() {
                    badges.push((label, None));
                }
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
            data.cell(&row.row_id, col_id)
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
/// set to local midnight after applying the supplied filter defaults.
#[allow(clippy::too_many_arguments)]
pub fn create_calendar_row_on_day(
    page: &mut PageDocSession,
    block_id: &str,
    view: &DatabaseView,
    data: &DatabaseData,
    row_id: &str,
    filter: Option<&Value>,
    day_index: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
    let (Some(start_col), _) = resolve_calendar_date_columns(view, data) else {
        return Ok(None);
    };
    if view.mode != DatabaseViewMode::Calendar {
        return Ok(None);
    }
    let (title, mut cells) = filter_default_cells(data, filter, offset_at_ms);
    cells.retain(|(id, _)| id != start_col);
    let ts_ms = day_index_to_local_midnight_ms(day_index, offset_at_ms);
    cells.push((start_col.to_string(), DatabaseCellSpec::Integer(ts_ms)));
    page.add_database_row_capturing_with_cells(
        block_id,
        row_id,
        title.as_deref().unwrap_or_default(),
        cells,
        now_ms,
    )
}

/// The title and the cells that a view filter gives a new row (`0.27.5`
/// `generateDefaultValues`): only unique top-level rules set a default.
pub(super) fn filter_default_cells(
    data: &DatabaseData,
    filter: Option<&Value>,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> (Option<String>, Vec<(String, DatabaseCellSpec)>) {
    let mut title = None;
    let mut cells = Vec::new();
    if let Some(conditions) = filter
        .and_then(|group| group.get("conditions"))
        .and_then(Value::as_array)
    {
        // Match BlockSuite's generateDefaultValues: only unique top-level rules set a default.
        let mut unique_rules = HashMap::new();
        for rule in conditions {
            if rule.get("type").and_then(Value::as_str) == Some("filter")
                && let Some(id) = rule
                    .get("left")
                    .and_then(|left| left.get("name"))
                    .and_then(Value::as_str)
            {
                unique_rules
                    .entry(id)
                    .and_modify(|rule| *rule = None)
                    .or_insert(Some(rule));
            }
        }
        let default_for = |id: &str, column_type: &str| {
            let rule = unique_rules.get(id).copied().flatten()?;
            calendar_filter_default(column_type, rule, offset_at_ms)
        };
        for column in &data.columns {
            let Some(value) = default_for(&column.id, &column.column_type) else {
                continue;
            };
            if column.column_type == "title" {
                if let DatabaseCellSpec::RichText(text) = value {
                    title = Some(text);
                }
            } else {
                cells.push((column.id.clone(), value));
            }
        }
        if title.is_none()
            && !data.columns.iter().any(|column| column.id == "title")
            && let Some(DatabaseCellSpec::RichText(text)) = default_for("title", "title")
        {
            title = Some(text);
        }
    }
    (title, cells)
}

/// Inserts an empty row before the first row for `New Record` (`0.27.5` `addRow('start')`). A
/// Table row takes the defaults of the view filter, as `TableSingleView.rowAdd` does.
pub fn create_row_at_start(
    page: &mut PageDocSession,
    block_id: &str,
    view: &DatabaseView,
    data: &DatabaseData,
    row_id: &str,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
    let filter = (view.mode == DatabaseViewMode::Table)
        .then_some(view.filter.as_ref())
        .flatten();
    let (title, cells) = filter_default_cells(data, filter, offset_at_ms);
    page.insert_database_row_at_with_cells(
        block_id,
        row_id,
        data.rows.first().map(|row| row.row_id.as_str()),
        title.as_deref().unwrap_or_default(),
        cells,
        false,
        now_ms,
    )
}

fn calendar_filter_default(
    column_type: &str,
    rule: &Value,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> Option<DatabaseCellSpec> {
    let function = rule.get("function")?.as_str()?;
    let arg = rule
        .get("args")
        .and_then(|args| args.get(0))
        .and_then(|arg| arg.get("value"));
    match (column_type, function) {
        ("checkbox", "isChecked" | "isUnchecked") => {
            Some(DatabaseCellSpec::Bool(function == "isChecked"))
        }
        ("title" | "rich-text", "contains" | "startsWith" | "endsWith" | "is") => {
            Some(DatabaseCellSpec::RichText(arg?.as_str()?.to_owned()))
        }
        ("text" | "link", "contains" | "startsWith" | "endsWith" | "is") => {
            Some(DatabaseCellSpec::Text(arg?.as_str()?.to_owned()))
        }
        (
            "number" | "progress",
            "equal" | "greatThan" | "lessThan" | "greatThanOrEqual" | "lessThanOrEqual",
        ) => {
            let value = arg?.as_f64()?
                + match function {
                    "greatThan" => 1.0,
                    "lessThan" => -1.0,
                    _ => 0.0,
                };
            Some(DatabaseCellSpec::Number(value))
        }
        ("select", "isOneOf") => Some(DatabaseCellSpec::Text(arg?.get(0)?.as_str()?.to_owned())),
        ("multi-select", "containsOneOf") => Some(DatabaseCellSpec::MultiSelect(vec![
            arg?.get(0)?.as_str()?.to_owned(),
        ])),
        ("multi-select", "containsAll") => {
            let values = arg?
                .as_array()?
                .iter()
                .map(|value| value.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?;
            Some(DatabaseCellSpec::MultiSelect(values))
        }
        ("date", "before" | "after") => {
            let ms = arg?.as_i64()?;
            let step = if function == "before" { -1 } else { 1 };
            let day = local_day_index(ms, offset_at_ms) + step;
            Some(DatabaseCellSpec::Integer(timestamp_on_day(
                ms,
                day,
                offset_at_ms,
            )))
        }
        _ => None,
    }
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
        .cell(row_id, start_col)
        .and_then(DatabaseCellValue::as_i64);
    let old_end = end_col
        .filter(|id| *id != start_col)
        .and_then(|id| data.cell(row_id, id).and_then(DatabaseCellValue::as_i64));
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

/// Full month names, January first.
const MONTH_NAMES: [Key; 12] = [
    Key::EditorDateMonthJanuary,
    Key::EditorDateMonthFebruary,
    Key::EditorDateMonthMarch,
    Key::EditorDateMonthApril,
    Key::EditorDateMonthMay,
    Key::EditorDateMonthJune,
    Key::EditorDateMonthJuly,
    Key::EditorDateMonthAugust,
    Key::EditorDateMonthSeptember,
    Key::EditorDateMonthOctober,
    Key::EditorDateMonthNovember,
    Key::EditorDateMonthDecember,
];

/// Format Calendar toolbar month title matching `calendar/pc/view.ts` (`month: 'long', year: 'numeric'`).
pub(crate) fn format_calendar_month_title(year: i32, month: u32, locale: Locale) -> String {
    let idx = month.saturating_sub(1).min(11) as usize;
    i18n::editor_database_calendar_month_title(locale, &MONTH_NAMES[idx].t(locale), &year)
}

#[cfg(test)]
mod tests {
    use ui::AppContext;

    use crate::i18n::Locale;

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
            assert_eq!(
                format_calendar_month_title(year, month, Locale::En),
                expected
            );
        }
    }

    fn make_calendar_test_data(
        rows: Vec<(&str, &str, i64, Option<i64>, Option<&str>, Vec<&str>)>,
        select_options: serde_json::Value,
    ) -> blocksuite_playground_doc::read::DatabaseData {
        use blocksuite_playground_doc::read::{
            DatabaseCalendarCard, DatabaseCalendarDate, DatabaseCellValue, DatabaseColumn,
            DatabaseData, DatabaseRow, DatabaseView, DatabaseViewMode, RichText,
        };
        use std::collections::BTreeMap;

        let rt = |s: &str| RichText {
            plain: s.to_string(),
            delta: Vec::new(),
        };
        let mut cells = BTreeMap::new();
        let mut db_rows = Vec::with_capacity(rows.len());
        for (row_id, title, start_ms, end_ms, sel, multi) in rows {
            db_rows.push(DatabaseRow {
                row_id: row_id.to_string(),
                title: rt(title),
                created_at: None,
            });
            cells.insert(
                (row_id.to_string(), "col-start".to_string()),
                DatabaseCellValue::Integer(start_ms),
            );
            if let Some(end_ms) = end_ms {
                cells.insert(
                    (row_id.to_string(), "col-end".to_string()),
                    DatabaseCellValue::Integer(end_ms),
                );
            }
            if let Some(sel) = sel {
                cells.insert(
                    (row_id.to_string(), "col-sel".to_string()),
                    DatabaseCellValue::Text(sel.to_string()),
                );
            }
            if !multi.is_empty() {
                cells.insert(
                    (row_id.to_string(), "col-multi".to_string()),
                    DatabaseCellValue::MultiSelect(multi.into_iter().map(str::to_string).collect()),
                );
            }
        }

        DatabaseData {
            title: rt("Cal"),
            columns: vec![
                DatabaseColumn {
                    id: "col-start".into(),
                    column_type: "date".into(),
                    name: "Start".into(),
                    data: serde_json::json!({}),
                },
                DatabaseColumn {
                    id: "col-end".into(),
                    column_type: "date".into(),
                    name: "End".into(),
                    data: serde_json::json!({}),
                },
                DatabaseColumn {
                    id: "col-sel".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: select_options.clone(),
                },
                DatabaseColumn {
                    id: "col-multi".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: select_options,
                },
            ],
            rows: db_rows,
            cells,
            views: vec![DatabaseView {
                id: "cal".into(),
                name: "Calendar".into(),
                mode: DatabaseViewMode::Calendar,
                group_by: None,
                group_properties: Vec::new(),
                filter: None,
                sort: None,
                columns: Vec::new(),
                header: None,
                date: Some(DatabaseCalendarDate {
                    start_column_id: Some("col-start".into()),
                    end_column_id: Some("col-end".into()),
                }),
                card: Some(DatabaseCalendarCard {
                    title_column_id: None,
                    visible_property_ids: vec!["col-sel".into(), "col-multi".into()],
                }),
                ui: None,
                extra: BTreeMap::new(),
            }],
        }
    }

    #[test]
    fn phone_out_of_range_selected_day_and_cross_month_drag_preview_render_full_agenda() {
        use crate::block_flow::FormFactor;
        use crate::database::{
            CalendarDragState, DatabaseHitKind, DatabaseUiState, days_from_civil,
            layout_database_block,
        };
        use crate::theme::PlaygroundTheme;
        use std::collections::BTreeMap;

        let jan_day = days_from_civil(2026, 1, 15);
        let mar_day = days_from_civil(2026, 3, 12);
        let may_day = days_from_civil(2026, 5, 20);
        let data = make_calendar_test_data(
            vec![
                (
                    "r-jan",
                    "Jan Event",
                    jan_day * 86_400_000,
                    None,
                    None,
                    vec![],
                ),
                (
                    "r-mar",
                    "Mar Event",
                    mar_day * 86_400_000,
                    None,
                    None,
                    vec![],
                ),
                (
                    "r-may",
                    "May Event",
                    may_day * 86_400_000,
                    None,
                    None,
                    vec![],
                ),
            ],
            serde_json::json!({}),
        );
        let platform = ui::HeadlessPlatform::new(390, 844, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ui::EmptyView)
                })
            })
            .expect("open window");
        let page_titles = BTreeMap::new();
        let utc = |_: i64| 0;

        // 1. Phone selected_day before and after visible March 2026 range.
        for (selected_day, expected_row) in [(jan_day, "r-jan"), (may_day, "r-may")] {
            let ui_state = DatabaseUiState {
                active_view_id: Some("cal".into()),
                calendar_month: Some((2026, 3)),
                calendar_selected_day: Some(selected_day),
                ..Default::default()
            };
            let out = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    layout_database_block(
                        &data,
                        &ui_state,
                        390.0,
                        PlaygroundTheme::Light,
                        ui::Direction::Ltr,
                        crate::i18n::Locale::En,
                        FormFactor::Phone,
                        false,
                        mar_day * 86_400_000,
                        &utc,
                        &page_titles,
                        window,
                    )
                })
                .expect("update window")
            });
            let open_rows: Vec<&str> = out
                .hits
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseHitKind::OpenRecord { row_id } => Some(row_id.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(open_rows, vec![expected_row], "selected_day={selected_day}");
        }

        // 2. Active cross-month drag from Jan into March 15 reflects in Phone buckets & agenda.
        let mar_target = days_from_civil(2026, 3, 15);
        let mut ui_state = DatabaseUiState {
            active_view_id: Some("cal".into()),
            calendar_month: Some((2026, 3)),
            calendar_selected_day: Some(mar_target),
            ..Default::default()
        };
        ui_state.authoring.calendar_drag = Some(CalendarDragState {
            row_id: "r-jan".into(),
            origin_day: jan_day,
            target_day: mar_target,
        });
        let out = app.update(|cx| {
            win.update(cx, |_, window, _| {
                layout_database_block(
                    &data,
                    &ui_state,
                    390.0,
                    PlaygroundTheme::Light,
                    ui::Direction::Ltr,
                    crate::i18n::Locale::En,
                    FormFactor::Phone,
                    false,
                    mar_day * 86_400_000,
                    &utc,
                    &page_titles,
                    window,
                )
            })
            .expect("update window")
        });
        let open_rows: Vec<&str> = out
            .hits
            .iter()
            .filter_map(|h| match &h.kind {
                DatabaseHitKind::OpenRecord { row_id } => Some(row_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(open_rows, vec!["r-jan"]);
    }

    #[test]
    fn select_option_lookup_prefers_earliest_index_on_id_value_collision() {
        use crate::block_flow::FormFactor;
        use crate::database::{DatabaseUiState, days_from_civil, get_calendar_visible_month_range};
        use crate::theme::PlaygroundTheme;
        use std::collections::BTreeMap;

        let mar_day = days_from_civil(2026, 3, 10);
        let options = serde_json::json!({
            "options": [
                { "id": "opt-0", "value": "shared", "color": "var(--affine-tag-red)" },
                { "id": "shared", "value": "later-val", "color": "var(--affine-tag-blue)" }
            ]
        });
        let data = make_calendar_test_data(
            vec![(
                "r1",
                "Collision",
                mar_day * 86_400_000,
                None,
                Some("shared"),
                vec!["shared"],
            )],
            options,
        );
        let ui_state = DatabaseUiState {
            active_view_id: Some("cal".into()),
            calendar_month: Some((2026, 3)),
            ..Default::default()
        };
        let platform = ui::HeadlessPlatform::new(1024, 768, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|_| {});
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ui::EmptyView)
                })
            })
            .expect("open window");
        let page_titles = BTreeMap::new();
        let utc = |_: i64| 0;
        let palette = PlaygroundTheme::Light.palette();
        let range = get_calendar_visible_month_range(2026, 3, 0);
        let entries = app.update(|cx| {
            win.update(cx, |_, window, _| {
                let ctx = super::DbRenderCtx {
                    cell_cache: None,
                    data: &data,
                    view: &data.views[0],
                    rows: &data.rows,
                    selectable_rows: &[],
                    ui_state: &ui_state,
                    width: 1024.0,
                    theme: PlaygroundTheme::Light,
                    palette,
                    direction: ui::Direction::Ltr,
                    locale: crate::i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    mobile_readonly: false,
                    now_ms: mar_day * 86_400_000,
                    offset_at_ms: &utc,
                    page_titles: &page_titles,
                    pointer_in_view: None,
                    window,
                };
                super::collect_calendar_entries(&ctx, "col-start", Some("col-end"), range, false)
            })
            .expect("update window")
        });
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].color.as_deref(), Some("var(--affine-tag-red)"));
        assert_eq!(
            entries[0].badges,
            vec![
                (
                    "shared".to_string(),
                    Some("var(--affine-tag-red)".to_string())
                ),
                (
                    "shared".to_string(),
                    Some("var(--affine-tag-red)".to_string())
                ),
            ]
        );
    }

    #[test]
    fn calendar_1k_multi_month_and_300_single_month_match_reference_field_by_field() {
        use crate::block_flow::FormFactor;
        use crate::database::{
            CalendarEntry, DatabaseUiState, create_calendar_month_layout, days_from_civil,
            get_calendar_visible_month_range,
        };
        use crate::theme::PlaygroundTheme;
        use std::collections::BTreeMap;

        let options = serde_json::json!({
            "options": [
                { "id": "opt-a", "value": "Alpha", "color": "var(--affine-tag-red)" },
                { "id": "opt-b", "value": "Beta", "color": "var(--affine-tag-blue)" },
                { "id": "opt-c", "value": "Gamma", "color": "var(--affine-tag-green)" }
            ]
        });

        let build_dataset = |count: usize, single_month: bool| {
            let mut rows = Vec::with_capacity(count);
            let mut owned_ids = Vec::with_capacity(count);
            for i in 0..count {
                owned_ids.push((format!("r-{i}"), format!("Event {i}")));
            }
            for (i, (rid, title)) in owned_ids.iter().enumerate() {
                let day = if single_month {
                    days_from_civil(2026, 3, (i % 28) as u32 + 1)
                } else {
                    days_from_civil(2026, (i % 12) as u32 + 1, ((i * 7) % 27) as u32 + 1)
                };
                let end = (i % 5 == 0).then_some((day + (i % 4) as i64 + 1) * 86_400_000);
                let sel = match i % 3 {
                    0 => Some("opt-a"),
                    1 => Some("opt-b"),
                    _ => Some("opt-c"),
                };
                let multi = if i % 2 == 0 {
                    vec!["opt-a", "opt-b"]
                } else {
                    vec!["opt-c"]
                };
                rows.push((
                    rid.as_str(),
                    title.as_str(),
                    day * 86_400_000,
                    end,
                    sel,
                    multi,
                ));
            }
            make_calendar_test_data(rows, options.clone())
        };

        let ref_collect_all = |ctx: &super::DbRenderCtx<'_>| -> Vec<CalendarEntry> {
            ctx.rows
                .iter()
                .filter_map(|row| {
                    let start_at = ctx
                        .data
                        .cells
                        .get(&(row.row_id.clone(), "col-start".to_string()))
                        .and_then(super::DatabaseCellValue::as_i64)?;
                    let end_at = ctx
                        .data
                        .cells
                        .get(&(row.row_id.clone(), "col-end".to_string()))
                        .and_then(super::DatabaseCellValue::as_i64)
                        .filter(|&e| e >= start_at);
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
                                .and_then(super::DatabaseCellValue::as_str)?;
                            c.select_options()
                                .into_iter()
                                .find(|o| o.id == val || o.value == val)
                                .map(|o| o.color)
                        });
                    let mut badges = Vec::new();
                    for id in &ctx.view.card.as_ref().unwrap().visible_property_ids {
                        let col = ctx.data.columns.iter().find(|c| c.id == *id).unwrap();
                        if let Some(v) = ctx.data.cells.get(&(row.row_id.clone(), id.clone())) {
                            let opts = col.select_options();
                            for k in v.as_string_list() {
                                let opt = opts.iter().find(|o| o.id == k || o.value == k);
                                badges.push(opt.map_or_else(
                                    || (k, None),
                                    |o| (o.value.clone(), Some(o.color.clone())),
                                ));
                            }
                        }
                    }
                    Some(CalendarEntry {
                        id: format!("database:{}", row.row_id),
                        row_id: row.row_id.clone(),
                        title: row.title.plain.clone(),
                        color,
                        start_at_ms: start_at,
                        end_at_ms: end_at,
                        badges,
                    })
                })
                .collect()
        };

        let platform = ui::HeadlessPlatform::new(1024, 768, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|_| {});
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ui::EmptyView)
                })
            })
            .expect("open window");
        let page_titles = BTreeMap::new();
        let utc = |_: i64| 0;
        let palette = PlaygroundTheme::Light.palette();
        let ui_state = DatabaseUiState {
            active_view_id: Some("cal".into()),
            calendar_month: Some((2026, 3)),
            ..Default::default()
        };
        let range = get_calendar_visible_month_range(2026, 3, 0);

        for (label, count, single_month) in [
            ("1k-multi-month", 1000usize, false),
            ("300-single-month", 300usize, true),
        ] {
            let data = build_dataset(count, single_month);
            let (all_entries, filtered_entries) = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let ctx = super::DbRenderCtx {
                        cell_cache: None,
                        data: &data,
                        view: &data.views[0],
                        rows: &data.rows,
                        selectable_rows: &[],
                        ui_state: &ui_state,
                        width: 1024.0,
                        theme: PlaygroundTheme::Light,
                        palette,
                        direction: ui::Direction::Ltr,
                        locale: crate::i18n::Locale::En,
                        form_factor: FormFactor::Phone,
                        mobile_readonly: false,
                        now_ms: days_from_civil(2026, 3, 10) * 86_400_000,
                        offset_at_ms: &utc,
                        page_titles: &page_titles,
                        pointer_in_view: None,
                        window,
                    };
                    (
                        ref_collect_all(&ctx),
                        super::collect_calendar_entries(
                            &ctx,
                            "col-start",
                            Some("col-end"),
                            range,
                            true,
                        ),
                    )
                })
                .expect("update window")
            });

            let layout_ref = create_calendar_month_layout(2026, 3, &all_entries, 0, &utc);
            let layout_new = create_calendar_month_layout(2026, 3, &filtered_entries, 0, &utc);
            assert_eq!(layout_new, layout_ref, "{label}: layout mismatch");

            let buckets =
                crate::database::calendar::PhoneDayBuckets::build(&filtered_entries, range, &utc);
            for day in range.from_day..=range.to_day {
                let ref_day: Vec<&CalendarEntry> = all_entries
                    .iter()
                    .filter(|e| {
                        let s = super::local_day_index(e.start_at_ms, &utc);
                        let end = e
                            .end_at_ms
                            .map_or(s, |em| super::local_day_index(em, &utc).max(s));
                        day >= s && day <= end
                    })
                    .collect();
                let new_day: Vec<&CalendarEntry> = buckets
                    .get(day)
                    .unwrap_or(&[])
                    .iter()
                    .map(|&idx| &filtered_entries[idx])
                    .collect();
                assert_eq!(new_day, ref_day, "{label}: day {day} bucket mismatch");
            }
        }
    }
}
