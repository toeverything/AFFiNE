//! Calendar view renderer for `affine:database` (`0.27.5` `calendar/layout.ts` &
//! `calendar-view-manager.ts`).

use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle, civil_from_days},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseHitKind, DatabaseHitTarget, InlineAxis,
    create_calendar_month_layout, days_from_civil, isolate_ltr, local_day_index,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_accent,
};

const PAD_X: f32 = 8.0;
const NAV_HEIGHT: f32 = 36.0;
const WEEKDAY_HEADER_HEIGHT: f32 = 26.0;
const DAY_NUMBER_HEIGHT: f32 = 24.0;
const EVENT_CHIP_HEIGHT: f32 = 22.0;
const EVENT_CHIP_GAP: f32 = 3.0;
const MIN_WEEK_HEIGHT: f32 = 80.0;
/// Short weekday names, Sunday first.
const WEEKDAYS: [Key; 7] = [
    Key::EditorDateWeekdayShortSun,
    Key::EditorDateWeekdayShortMon,
    Key::EditorDateWeekdayShortTue,
    Key::EditorDateWeekdayShortWed,
    Key::EditorDateWeekdayShortThu,
    Key::EditorDateWeekdayShortFri,
    Key::EditorDateWeekdayShortSat,
];

pub(crate) use super::calendar_edit::format_calendar_month_title;
use super::calendar_edit::push_calendar_event_chip;
pub use super::calendar_edit::resolve_calendar_display_month;

pub(super) fn render_calendar_view(
    ctx: &DbRenderCtx<'_>,
    top_y: f32,
    phone_calendar_can_add: bool,
) -> (
    f32,
    f32,
    Vec<DatabasePrim>,
    Vec<DatabaseHitTarget>,
    Vec<DatabaseAuthoringHit>,
    Option<(f32, f32)>,
) {
    let mut prims = Vec::new();
    let mut hits = Vec::new();
    let mut authoring_hits = Vec::new();

    let (start_col_id, end_col_id) =
        super::calendar_edit::resolve_calendar_date_columns(ctx.view, ctx.data);

    let Some(start_col_id) = start_col_id else {
        let empty_rect = FlowRect::new(PAD_X, top_y, (ctx.width - 2.0 * PAD_X).max(1.0), 76.0);
        prims.push(DatabasePrim::Quad {
            rect: empty_rect,
            fill: Some(ctx.palette.background_secondary),
            border: Some(ctx.palette.border),
            radius: 6.0,
            dashed: false,
        });
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseCalendarNoDateProperty.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_sm_px,
                400.0,
                ctx.palette.text_secondary,
            ),
            empty_rect.x + 12.0,
            empty_rect.y,
            (empty_rect.w - 24.0).max(1.0),
            76.0,
            InlineAlign::Center,
        ));
        return (76.0, 0.0, prims, hits, authoring_hits, None);
    };

    // Determine displayed month via the single authoritative resolver.
    let today_day = local_day_index(ctx.now_ms, ctx.offset_at_ms);
    let is_phone = ctx.form_factor == crate::block_flow::FormFactor::Phone;
    let (year, month) = resolve_calendar_display_month(
        ctx.view,
        ctx.data,
        ctx.rows,
        ctx.ui_state,
        ctx.form_factor,
        ctx.now_ms,
        ctx.offset_at_ms,
    );
    let visible_range = super::get_calendar_visible_month_range(year, month, 0);
    let mut entries = super::calendar_edit::collect_calendar_entries(
        ctx,
        start_col_id,
        end_col_id,
        visible_range,
        is_phone,
    );

    let preview_range = ctx
        .ui_state
        .authoring
        .calendar_drag
        .as_ref()
        .and_then(|drag| {
            let entry = entries
                .iter_mut()
                .find(|entry| entry.row_id == drag.row_id)?;
            Some(super::calendar_edit::preview_event_range(
                entry,
                drag.target_day,
                ctx.ui_state.authoring.calendar_resize_end,
                ctx.offset_at_ms,
            ))
        });
    let layout = create_calendar_month_layout(year, month, &entries, 0, ctx.offset_at_ms);
    let grid_w = (ctx.width - 2.0 * PAD_X).max(280.0);
    let col_w = (grid_w / 7.0).floor();
    let actual_grid_w = col_w * 7.0;
    let axis = InlineAxis::new(ctx.direction, actual_grid_w);

    // 1. Month navigation bar: `"March 2026"` + `Today  <  >` (hiding `Today` in current month).
    let (today_y, today_m, _) = crate::block_flow::civil_from_days(today_day);
    let in_today_month = year == today_y as i32 && month == today_m;
    let mut y = top_y;
    let nav_h = if is_phone { 44.0 } else { NAV_HEIGHT };
    let btn_h = if is_phone { 44.0 } else { 28.0 };
    let (step_w, today_w) = if is_phone { (44.0, 62.0) } else { (28.0, 56.0) };
    let mut nav_buttons: Vec<(f32, DatabaseHitKind)> = Vec::with_capacity(3);
    if ctx.direction.is_rtl() {
        nav_buttons.push((step_w, DatabaseHitKind::CalendarNextMonth));
        nav_buttons.push((step_w, DatabaseHitKind::CalendarPrevMonth));
        if !in_today_month {
            nav_buttons.push((today_w, DatabaseHitKind::CalendarToday));
        }
    } else {
        if !in_today_month {
            nav_buttons.push((today_w, DatabaseHitKind::CalendarToday));
        }
        nav_buttons.push((step_w, DatabaseHitKind::CalendarPrevMonth));
        nav_buttons.push((step_w, DatabaseHitKind::CalendarNextMonth));
    }
    let month_label = isolate_ltr(&format_calendar_month_title(year, month, ctx.locale));
    let month_w = (actual_grid_w - 140.0).clamp(140.0, 220.0);
    let (month_x, month_align) = if ctx.direction.is_rtl() {
        (
            PAD_X + (actual_grid_w - month_w).max(0.0),
            InlineAlign::Right,
        )
    } else {
        (PAD_X, InlineAlign::Left)
    };
    let title_style = InlineStyle::new(
        FONT_SANS,
        TYPOGRAPHY.font_base_px,
        600.0,
        ctx.palette.text_primary,
    );
    prims.push(ctx.single_line_clipped(
        &month_label,
        title_style,
        month_x,
        y,
        month_w,
        nav_h,
        month_align,
    ));

    let total_nav_w: f32 = nav_buttons.iter().map(|(w, _)| *w).sum::<f32>() + 12.0;
    let mut bx = if ctx.direction.is_rtl() {
        PAD_X
    } else {
        PAD_X + (actual_grid_w - total_nav_w).max(110.0)
    };
    let btn_y = y + (nav_h - btn_h) * 0.5;
    for (bw, kind) in nav_buttons {
        let rect = FlowRect::new(bx, btn_y, bw, btn_h);
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(ctx.palette.background),
            border: Some(ctx.palette.border),
            radius: if is_phone { 8.0 } else { 6.0 },
            dashed: false,
        });
        let icon = match kind {
            DatabaseHitKind::CalendarPrevMonth => Some(&icons::ARROW_LEFT_SMALL),
            DatabaseHitKind::CalendarNextMonth => Some(&icons::ARROW_RIGHT_SMALL),
            _ => None,
        };
        if let Some(icon) = icon {
            let icon_sz = if is_phone { 16.0 } else { 14.0 };
            let icon_rect = FlowRect::new(
                rect.x + (rect.w - icon_sz) * 0.5,
                rect.y + (rect.h - icon_sz) * 0.5,
                icon_sz,
                icon_sz,
            );
            prims.push(DatabasePrim::Icon {
                rect: icon_rect,
                icon: IconPaint::from_def(icon),
                color: ctx.palette.icon,
            });
        } else {
            let btn_style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                500.0,
                ctx.palette.brand,
            );
            prims.push(ctx.single_line_clipped(
                Key::EditorDatabaseCalendarToday.t(ctx.locale),
                btn_style,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                InlineAlign::Center,
            ));
        }
        hits.push(DatabaseHitTarget {
            rect,
            kind,
            scrolls_x: false,
        });
        bx += bw + 6.0;
    }
    y += nav_h + 8.0;

    // 2. Weekday header row (`calendar/pc/styles.ts`: transparent borderless labels).
    let weekday_align = if is_phone {
        InlineAlign::Center
    } else if ctx.direction.is_rtl() {
        InlineAlign::Right
    } else {
        InlineAlign::Left
    };
    for (col_idx, name) in WEEKDAYS.iter().enumerate() {
        let visual_col = axis.map_col_span(7, col_idx, 1);
        let rect = FlowRect::new(
            PAD_X + visual_col as f32 * col_w,
            y,
            col_w,
            WEEKDAY_HEADER_HEIGHT,
        );
        prims.push(ctx.single_line_clipped(
            name.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                500.0,
                ctx.palette.text_secondary,
            ),
            rect.x + 6.0,
            rect.y,
            (rect.w - 12.0).max(1.0),
            WEEKDAY_HEADER_HEIGHT,
            weekday_align,
        ));
    }
    y += WEEKDAY_HEADER_HEIGHT;

    // 3. Phone compact month dots + selected-day agenda list, or full week grid.
    if is_phone {
        let day_buckets =
            super::calendar::PhoneDayBuckets::build(&entries, layout.range, ctx.offset_at_ms);
        let selected_day = ctx.ui_state.calendar_selected_day.unwrap_or_else(|| {
            if in_today_month {
                today_day
            } else {
                days_from_civil(year, month, 1)
            }
        });

        let phone_cell_h = 44.0_f32;
        for week in &layout.weeks {
            for (col_idx, day) in week.iter().enumerate() {
                let visual_col = axis.map_col_span(7, col_idx, 1);
                let cell_rect =
                    FlowRect::new(PAD_X + visual_col as f32 * col_w, y, col_w, phone_cell_h);
                let is_today = day.day_index == today_day;
                let is_selected = day.day_index == selected_day;
                let fill = if is_selected {
                    ctx.palette.brand.opacity(0.14)
                } else if day.in_month {
                    ctx.palette.background
                } else {
                    ctx.palette.background_secondary.opacity(0.4)
                };
                prims.push(DatabasePrim::Quad {
                    rect: cell_rect,
                    fill: Some(fill),
                    border: Some(if is_selected {
                        ctx.palette.brand.opacity(0.55)
                    } else {
                        ctx.palette.border
                    }),
                    radius: if is_selected { 6.0 } else { 0.0 },
                    dashed: false,
                });
                let day_label = isolate_ltr(&day.day.to_string());
                let badge_w = 24.0;
                let badge_x = cell_rect.x + (cell_rect.w - badge_w) * 0.5;
                if is_today {
                    prims.push(DatabasePrim::Quad {
                        rect: FlowRect::new(badge_x, cell_rect.y + 4.0, badge_w, 22.0),
                        fill: Some(ctx.palette.brand),
                        border: None,
                        radius: 11.0,
                        dashed: false,
                    });
                }
                let day_ink = if is_today {
                    ctx.palette.on_accent
                } else if day.in_month {
                    ctx.palette.text_primary
                } else {
                    ctx.palette.text_secondary
                };
                prims.push(ctx.single_line_clipped(
                    &day_label,
                    InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px + 1.0,
                        if is_today || is_selected {
                            600.0
                        } else {
                            500.0
                        },
                        day_ink,
                    ),
                    cell_rect.x,
                    cell_rect.y + 4.0,
                    cell_rect.w,
                    22.0,
                    InlineAlign::Center,
                ));

                // Up to 3 colored event dots centered below the day number.
                let day_indices = day_buckets.get(day.day_index).unwrap_or(&[]);
                let dot_count = day_indices.len().min(3);
                if dot_count > 0 {
                    let dot_d = 5.0_f32;
                    let dot_gap = 3.0_f32;
                    let total_dots_w =
                        dot_count as f32 * dot_d + (dot_count.saturating_sub(1)) as f32 * dot_gap;
                    let mut dot_x = cell_rect.x + (cell_rect.w - total_dots_w) * 0.5;
                    let dot_y = cell_rect.y + 31.0;
                    for &entry_idx in &day_indices[..dot_count] {
                        let entry = &entries[entry_idx];
                        let dot_color = entry
                            .color
                            .as_deref()
                            .map_or(ctx.palette.brand, |c| resolve_tag_accent(c, ctx.theme));
                        prims.push(DatabasePrim::Quad {
                            rect: FlowRect::new(dot_x, dot_y, dot_d, dot_d),
                            fill: Some(dot_color),
                            border: None,
                            radius: dot_d * 0.5,
                            dashed: false,
                        });
                        dot_x += dot_d + dot_gap;
                    }
                }
                hits.push(DatabaseHitTarget {
                    rect: cell_rect,
                    kind: DatabaseHitKind::CalendarSelectDay {
                        day_index: day.day_index,
                    },
                    scrolls_x: false,
                });
            }
            y += phone_cell_h;
        }

        // Selected-day agenda card list below the calendar grid.
        y += 12.0;
        let (sy, sm, sd) = civil_from_days(selected_day);
        let agenda_indices = day_buckets.agenda_for_day(selected_day, &entries, ctx.offset_at_ms);
        let agenda_header = format!("{sy:04}-{sm:02}-{sd:02} ({})", agenda_indices.len());
        let agenda_w = actual_grid_w.min((ctx.width - 2.0 * PAD_X).max(1.0));
        let agenda_axis = InlineAxis::new(ctx.direction, agenda_w);
        let (mut header_w, mut header_h) = (agenda_w, 22.0);
        if phone_calendar_can_add
            && !ctx.mobile_readonly
            && ctx.ui_state.calendar_can_create_row()
            && (sy, sm) == (i64::from(year), month)
        {
            let button_w = 94.0_f32.min(agenda_w);
            let rect = FlowRect::new(
                PAD_X + agenda_axis.map_x(agenda_w - button_w, button_w),
                y,
                button_w,
                44.0,
            );
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(rect.x, y + 6.0, button_w, 32.0),
                fill: Some(ctx.palette.brand.opacity(0.10)),
                border: None,
                radius: 6.0,
                dashed: false,
            });
            prims.push(ctx.single_line_clipped(
                Key::EditorDatabaseCalendarNewRow.t(ctx.locale),
                InlineStyle::new(FONT_SANS, 12.0, 500.0, ctx.palette.brand),
                rect.x,
                y,
                rect.w,
                rect.h,
                InlineAlign::Center,
            ));
            hits.push(DatabaseHitTarget {
                rect,
                kind: DatabaseHitKind::CalendarNewRow {
                    view_id: ctx.view.id.clone(),
                    day_index: selected_day,
                },
                scrolls_x: false,
            });
            header_w = (agenda_w - button_w - 8.0).max(1.0);
            header_h = rect.h;
        }
        prims.push(ctx.single_line_clipped(
            &agenda_header,
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                600.0,
                ctx.palette.text_secondary,
            ),
            PAD_X + agenda_axis.map_x(0.0, header_w),
            y,
            header_w,
            header_h,
            if ctx.direction.is_rtl() {
                InlineAlign::Right
            } else {
                InlineAlign::Left
            },
        ));
        y += header_h + 4.0;

        if agenda_indices.is_empty() {
            let empty_rect = FlowRect::new(PAD_X, y, actual_grid_w, 44.0);
            prims.push(DatabasePrim::Quad {
                rect: empty_rect,
                fill: Some(ctx.palette.background_secondary),
                border: Some(ctx.palette.border),
                radius: 10.0,
                dashed: false,
            });
            prims.push(ctx.single_line_clipped(
                Key::EditorDatabaseCalendarNoEvents.t(ctx.locale),
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px + 1.0,
                    400.0,
                    ctx.palette.text_secondary,
                ),
                empty_rect.x + 12.0,
                empty_rect.y,
                (empty_rect.w - 24.0).max(1.0),
                44.0,
                InlineAlign::Center,
            ));
            y += 48.0;
        } else {
            for &entry_idx in agenda_indices.iter() {
                let entry = &entries[entry_idx];
                let card_h = 48.0_f32;
                let card_rect = FlowRect::new(PAD_X, y, actual_grid_w, card_h);
                let accent = entry
                    .color
                    .as_deref()
                    .map_or(ctx.palette.brand, |c| resolve_tag_accent(c, ctx.theme));
                prims.push(DatabasePrim::Quad {
                    rect: card_rect,
                    fill: Some(ctx.palette.background_secondary),
                    border: Some(ctx.palette.border),
                    radius: 10.0,
                    dashed: false,
                });
                let bar_x = if ctx.direction.is_rtl() {
                    card_rect.right() - 10.0
                } else {
                    card_rect.x + 6.0
                };
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(bar_x, card_rect.y + 8.0, 4.0, card_h - 16.0),
                    fill: Some(accent),
                    border: None,
                    radius: 2.0,
                    dashed: false,
                });
                prims.push(ctx.single_line_clipped(
                    &entry.title,
                    InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_sm_px,
                        500.0,
                        ctx.palette.text_primary,
                    ),
                    card_rect.x + 18.0,
                    card_rect.y,
                    (card_rect.w - 36.0).max(1.0),
                    card_h,
                    if ctx.direction.is_rtl() {
                        InlineAlign::Right
                    } else {
                        InlineAlign::Left
                    },
                ));
                hits.push(DatabaseHitTarget {
                    rect: card_rect,
                    kind: DatabaseHitKind::OpenRecord {
                        row_id: entry.row_id.clone(),
                    },
                    scrolls_x: false,
                });
                y += card_h + 6.0;
            }
        }
        return (y - top_y, 0.0, prims, hits, authoring_hits, None);
    }

    // 3b. Desktop / Tablet full week rows, multi-day range segments, and single-day entries.
    let grid_border = ctx.palette.border.opacity(0.58);
    let chip_tint_alpha = match ctx.theme {
        crate::theme::PlaygroundTheme::Light => 0.12,
        crate::theme::PlaygroundTheme::Dark => 0.22,
    };
    let grid_top_y = y;
    let mut hide_active_row = (!ctx.mobile_readonly)
        .then(|| {
            ctx.ui_state
                .authoring
                .active_cell
                .as_ref()
                .filter(|ed| ed.col_type == "title" && ed.error.is_none())
                .map(|ed| (ed.row_id.as_str(), ed.calendar_day_index))
        })
        .flatten();
    // Only an active inline title editor opened inside Calendar (or an active Calendar drag)
    // owns the pointer and hides day `+` buttons — never a cell editor left open in another view.
    let calendar_title_editing = (!ctx.mobile_readonly)
        && ctx
            .ui_state
            .authoring
            .active_cell
            .as_ref()
            .is_some_and(|ed| {
                ed.col_type == "title" && ed.error.is_none() && ed.calendar_day_index.is_some()
            });
    let day_plus_allowed =
        !calendar_title_editing && ctx.ui_state.authoring.calendar_drag.is_none();
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(PAD_X, grid_top_y, actual_grid_w, 1.0),
        grid_border,
    ));
    for (week_index, week) in layout.weeks.iter().enumerate() {
        let max_slots = week
            .iter()
            .map(|d| d.segment_slots + d.entries.len())
            .max()
            .unwrap_or(0);
        let week_h =
            (DAY_NUMBER_HEIGHT + max_slots as f32 * (EVENT_CHIP_HEIGHT + EVENT_CHIP_GAP) + 10.0)
                .max(MIN_WEEK_HEIGHT);

        // Day cells.
        for (col_idx, day) in week.iter().enumerate() {
            let visual_col = axis.map_col_span(7, col_idx, 1);
            let cell_rect = FlowRect::new(PAD_X + visual_col as f32 * col_w, y, col_w, week_h);
            let is_today = day.day_index == today_day;
            let is_drag_target = preview_range
                .as_ref()
                .is_some_and(|range| range.contains(&day.day_index));
            let cell_fill = if is_drag_target {
                Some(ctx.palette.brand.opacity(0.04))
            } else if is_today {
                Some(ctx.palette.brand.opacity(0.06))
            } else if !day.in_month {
                Some(ctx.palette.background_secondary.opacity(0.45))
            } else {
                None
            };
            if cell_fill.is_some() {
                prims.push(DatabasePrim::Quad {
                    rect: cell_rect,
                    fill: cell_fill,
                    border: None,
                    radius: 0.0,
                    dashed: false,
                });
            }
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(cell_rect.right() - 1.0, cell_rect.y, 1.0, cell_rect.h),
                grid_border,
            ));
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(cell_rect.x, cell_rect.bottom() - 1.0, cell_rect.w, 1.0),
                grid_border,
            ));
            let show_plus = day.in_month
                && day_plus_allowed
                && ctx.form_factor.is_touch_form_factor()
                && ctx.ui_state.calendar_selected_day == Some(day.day_index);
            super::calendar_edit::render_calendar_day_controls(
                ctx,
                cell_rect,
                day.day_index,
                show_plus,
                &mut prims,
                &mut authoring_hits,
            );
            hits.push(DatabaseHitTarget {
                rect: cell_rect,
                kind: DatabaseHitKind::CalendarSelectDay {
                    day_index: day.day_index,
                },
                scrolls_x: false,
            });
            let day_label = isolate_ltr(&day.day.to_string());
            let day_ink = if is_today {
                ctx.palette.brand
            } else if day.in_month {
                ctx.palette.text_primary
            } else {
                ctx.palette.text_secondary.opacity(0.6)
            };
            let day_align = if ctx.direction.is_rtl() {
                InlineAlign::Right
            } else {
                InlineAlign::Left
            };
            prims.push(ctx.single_line_clipped(
                &day_label,
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    if is_today { 600.0 } else { 500.0 },
                    day_ink,
                ),
                cell_rect.x + 6.0,
                cell_rect.y + 3.0,
                (cell_rect.w - 12.0).max(1.0),
                DAY_NUMBER_HEIGHT,
                day_align,
            ));

            // Single-day event chips stacked below any range segments in this day.
            let mut chip_y = y
                + DAY_NUMBER_HEIGHT
                + day.segment_slots as f32 * (EVENT_CHIP_HEIGHT + EVENT_CHIP_GAP);
            for entry in &day.entries {
                let chip_rect = FlowRect::new(
                    cell_rect.x + 4.0,
                    chip_y,
                    (cell_rect.w - 8.0).max(1.0),
                    EVENT_CHIP_HEIGHT,
                );
                push_calendar_event_chip(
                    ctx,
                    chip_rect,
                    entry,
                    chip_tint_alpha,
                    4.0,
                    true,
                    6.0,
                    Some(day.day_index),
                    &mut hide_active_row,
                    &mut prims,
                    &mut hits,
                    &mut authoring_hits,
                );
                chip_y += EVENT_CHIP_HEIGHT + EVENT_CHIP_GAP;
            }
            if ctx.mobile_readonly {
                hits.push(DatabaseHitTarget {
                    rect: cell_rect,
                    kind: DatabaseHitKind::CellReadOnly,
                    scrolls_x: false,
                });
            }
        }

        // Multi-day range segments for this week (mirrored cleanly in RTL via `map_col_span`).
        for seg in layout
            .segments
            .iter()
            .filter(|s| s.week_index == week_index)
        {
            let visual_start = axis.map_col_span(7, seg.start_index, seg.span);
            let seg_x = PAD_X
                + visual_start as f32 * col_w
                + if seg.starts_before_week { 0.0 } else { 4.0 };
            let seg_right_trim = if seg.ends_after_week { 0.0 } else { 4.0 };
            let seg_w = (seg.span as f32 * col_w
                - if seg.starts_before_week { 0.0 } else { 4.0 }
                - seg_right_trim)
                .max(8.0);
            let seg_y =
                y + DAY_NUMBER_HEIGHT + seg.slot as f32 * (EVENT_CHIP_HEIGHT + EVENT_CHIP_GAP);
            let seg_rect = FlowRect::new(seg_x, seg_y, seg_w, EVENT_CHIP_HEIGHT);
            let radius = if seg.starts_before_week && seg.ends_after_week {
                0.0
            } else {
                4.0
            };
            push_calendar_event_chip(
                ctx,
                seg_rect,
                &seg.entry,
                chip_tint_alpha,
                radius,
                !seg.starts_before_week,
                7.0,
                week.get(seg.start_index).map(|d| d.day_index),
                &mut hide_active_row,
                &mut prims,
                &mut hits,
                &mut authoring_hits,
            );
        }

        y += week_h;
    }
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(PAD_X, grid_top_y, 1.0, (y - grid_top_y).max(1.0)),
        grid_border,
    ));

    if layout.segments.is_empty()
        && layout
            .weeks
            .iter()
            .flatten()
            .all(|day| day.entries.is_empty())
    {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseCalendarEmptyTitle.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_sm_px,
                500.0,
                ctx.palette.text_secondary,
            ),
            PAD_X,
            grid_top_y + (y - grid_top_y) * 0.5 - 14.0,
            actual_grid_w,
            24.0,
            InlineAlign::Center,
        ));
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseCalendarEmptyDescription.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                ctx.palette.text_secondary,
            ),
            PAD_X,
            grid_top_y + (y - grid_top_y) * 0.5 + 10.0,
            actual_grid_w,
            20.0,
            InlineAlign::Center,
        ));
    }
    let max_scroll_x = (actual_grid_w + 2.0 * PAD_X - ctx.width).max(0.0).ceil();
    (y - top_y, max_scroll_x, prims, hits, authoring_hits, None)
}
