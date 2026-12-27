//! `Date` cell picker popover (`0.27.5` `date-picker`): a month header with `Today` and month
//! paging, a Sunday-first `7 × 6` day grid that marks today and the picked day, and `Clear`.

use blocksuite_playground_doc::read::DatabaseCellValue;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle, civil_from_days},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    ActiveCellEditor, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseViewAction,
    MONTH_SHORT,
    authoring::DatePickerMode,
    days_from_civil, local_day_index,
    render::{DatabasePrim, DbRenderCtx},
    weekday_from_days,
};

pub(crate) const PAD: f32 = 10.0;
pub(crate) const HEADER_H: f32 = 32.0;
pub(crate) const WEEKDAY_H: f32 = 24.0;
pub(crate) const CELL_W: f32 = 32.0;
pub(crate) const CELL_H: f32 = 30.0;
pub(crate) const FOOTER_H: f32 = 30.0;

pub(crate) const MIN_YEAR: i32 = 1000;
pub(crate) const MAX_YEAR: i32 = 2099;
/// Two-letter weekday names, Sunday first.
pub(crate) const WEEKDAYS: [Key; 7] = [
    Key::EditorDateWeekdayMinSu,
    Key::EditorDateWeekdayMinMo,
    Key::EditorDateWeekdayMinTu,
    Key::EditorDateWeekdayMinWe,
    Key::EditorDateWeekdayMinTh,
    Key::EditorDateWeekdayMinFr,
    Key::EditorDateWeekdayMinSa,
];

/// Local day index of the stored value of the `Date` cell under `editor`.
pub(super) fn picked_day(ctx: &DbRenderCtx<'_>, editor: &ActiveCellEditor) -> Option<i64> {
    let ts = ctx
        .data
        .cells
        .get(&(editor.row_id.clone(), editor.column_id.clone()))
        .and_then(DatabaseCellValue::as_i64)?;
    Some(local_day_index(ts, ctx.offset_at_ms))
}

/// The `(year, month)` the picker shows: the paged month, else the month of the picked day,
/// else the current month.
pub(crate) fn shown_month(
    paged: Option<(i32, u32)>,
    picked: Option<i64>,
    today: i64,
) -> (i32, u32) {
    paged.unwrap_or_else(|| {
        let (y, m, _) = civil_from_days(picked.unwrap_or(today));
        (y as i32, m)
    })
}

/// Step `(year, month)` by `delta` months.
pub(crate) fn step_month((year, month): (i32, u32), delta: i32) -> (i32, u32) {
    let total = (year * 12 + month as i32 - 1)
        .saturating_add(delta)
        .clamp(MIN_YEAR * 12, MAX_YEAR * 12 + 11);
    (total.div_euclid(12), total.rem_euclid(12) as u32 + 1)
}

pub(crate) fn year_page(cursor: i32) -> std::ops::RangeInclusive<i32> {
    let start = MIN_YEAR + (cursor.clamp(MIN_YEAR, MAX_YEAR) - MIN_YEAR) / 12 * 12;
    start..=(start + 11).min(MAX_YEAR)
}

/// The 42 day indexes of the Sunday-first grid that shows `(year, month)`.
pub(crate) fn month_grid((year, month): (i32, u32)) -> [i64; 42] {
    let first = days_from_civil(year, month, 1);
    let start = first - i64::from(weekday_from_days(first));
    std::array::from_fn(|i| start + i as i64)
}

pub(crate) fn measure_date_picker() -> (f32, f32) {
    (
        7.0 * CELL_W + 2.0 * PAD,
        2.0 * PAD + HEADER_H + WEEKDAY_H + 6.0 * CELL_H + 6.0 + FOOTER_H,
    )
}

fn push_button(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    label: &str,
    action: DatabaseViewAction,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let style = match action {
        DatabaseViewAction::DatePickerToggleMonths | DatabaseViewAction::DatePickerToggleYears => {
            InlineStyle::new(FONT_SANS, 14.0, 600.0, ctx.palette.text_primary)
        }
        DatabaseViewAction::DatePickerToday => {
            InlineStyle::new(FONT_SANS, 12.0, 400.0, ctx.palette.icon)
        }
        _ => InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            500.0,
            ctx.palette.text_secondary,
        ),
    };
    prims.push(ctx.single_line_clipped(
        label,
        style,
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        InlineAlign::Center,
    ));
    hits.push(DatabaseAuthoringHit {
        rect,
        kind: DatabaseAuthoringHitKind::View(action),
        scrolls_x: false,
    });
}

/// Paint the picker of the `Date` cell under `editor` at `rect` (screen space).
pub(super) fn render_date_picker_at(
    ctx: &DbRenderCtx<'_>,
    editor: &ActiveCellEditor,
    rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let today = local_day_index(ctx.now_ms, ctx.offset_at_ms);
    let picked = picked_day(ctx, editor);
    let month = shown_month(ctx.ui_state.authoring.date_picker_month, picked, today);
    let x0 = rect.x + PAD;
    let mut y = rect.y + PAD;

    let mode = ctx.ui_state.authoring.date_picker_mode;
    let (left, right_enabled) = match mode {
        DatePickerMode::Days => (month > (MIN_YEAR, 1), month < (MAX_YEAR, 12)),
        DatePickerMode::Months(year) => (year > MIN_YEAR, year < MAX_YEAR),
        DatePickerMode::Years(cursor) => {
            let years = year_page(cursor);
            (*years.start() > MIN_YEAR, *years.end() < MAX_YEAR)
        }
    };
    let nav_y = y + (HEADER_H - 20.0) * 0.5;
    let right = x0 + 7.0 * CELL_W;
    let day_mode = mode == DatePickerMode::Days;

    let nav_left = right - if day_mode { 92.0 } else { 56.0 };
    for (x, delta, enabled, icon) in [
        (nav_left, -1, left, &ui_tokens::icons::ARROW_LEFT_SMALL),
        (
            right - 20.0,
            1,
            right_enabled,
            &ui_tokens::icons::ARROW_RIGHT_SMALL,
        ),
    ] {
        let button = FlowRect::new(x, nav_y, 20.0, 20.0);
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(button.x + 2.0, button.y + 2.0, 16.0, 16.0),
            icon: IconPaint::from_def(icon),
            color: if enabled {
                ctx.palette.icon
            } else {
                ctx.palette.icon.opacity(0.5)
            },
        });
        if enabled {
            hits.push(DatabaseAuthoringHit {
                rect: button,
                kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::DatePickerStepMonth {
                    delta,
                }),
                scrolls_x: false,
            });
        }
    }

    if day_mode {
        for (x, width, label, action) in [
            (
                x0,
                34.0,
                MONTH_SHORT[month.1 as usize - 1].t(ctx.locale).to_owned(),
                DatabaseViewAction::DatePickerToggleMonths,
            ),
            (
                x0 + 34.0,
                43.0,
                month.0.to_string(),
                DatabaseViewAction::DatePickerToggleYears,
            ),
            (
                nav_left + 24.0,
                44.0,
                Key::EditorDatabaseDatePickerToday.t(ctx.locale).into(),
                DatabaseViewAction::DatePickerToday,
            ),
        ] {
            push_button(
                ctx,
                FlowRect::new(x, y + 3.0, width, 26.0),
                &label,
                action,
                prims,
                hits,
            );
        }
    } else {
        let (label, toggle) = match mode {
            DatePickerMode::Months(year) => {
                (year.to_string(), DatabaseViewAction::DatePickerToggleMonths)
            }
            DatePickerMode::Years(cursor) => {
                let years = year_page(cursor);
                (
                    format!("{}-{}", years.start(), years.end()),
                    DatabaseViewAction::DatePickerToggleYears,
                )
            }
            DatePickerMode::Days => return,
        };
        push_button(
            ctx,
            FlowRect::new(x0, y + 3.0, 78.0, 26.0),
            &label,
            toggle,
            prims,
            hits,
        );
        quick_select(ctx, (x0, y + HEADER_H), mode, month, picked, prims, hits);
        return;
    }
    y += HEADER_H;

    // 2. Weekday labels.
    for (i, label) in WEEKDAYS.iter().enumerate() {
        prims.push(ctx.single_line_clipped(
            label.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                500.0,
                ctx.palette.text_secondary,
            ),
            x0 + i as f32 * CELL_W,
            y,
            CELL_W,
            WEEKDAY_H,
            InlineAlign::Center,
        ));
    }
    y += WEEKDAY_H;

    // 3. Day grid.
    for (i, day) in month_grid(month).into_iter().enumerate() {
        let cell = FlowRect::new(
            x0 + (i % 7) as f32 * CELL_W,
            y + (i / 7) as f32 * CELL_H,
            CELL_W,
            CELL_H,
        );
        let mark = FlowRect::new(cell.x + 2.0, cell.y + 2.0, CELL_W - 4.0, CELL_H - 4.0);
        let (_, m, d) = civil_from_days(day);
        let is_picked = picked == Some(day);
        let ink = if is_picked {
            ui::white()
        } else if day == today {
            ctx.palette.brand
        } else if m == month.1 {
            ctx.palette.text_primary
        } else {
            ctx.palette.placeholder
        };
        if is_picked || day == today {
            prims.push(DatabasePrim::Quad {
                rect: mark,
                fill: is_picked.then_some(ctx.palette.brand),
                border: (!is_picked).then_some(ctx.palette.brand),
                radius: 6.0,
                dashed: false,
            });
        }
        prims.push(ctx.single_line_clipped(
            &d.to_string(),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                if is_picked || day == today {
                    600.0
                } else {
                    400.0
                },
                ink,
            ),
            cell.x,
            cell.y,
            cell.w,
            cell.h,
            InlineAlign::Center,
        ));
        hits.push(DatabaseAuthoringHit {
            rect: mark,
            kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::DatePickerPick {
                day_index: day,
            }),
            scrolls_x: false,
        });
    }
    y += 6.0 * CELL_H + 6.0;

    // 4. Footer `Clear`.
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(x0, y - 3.0, 7.0 * CELL_W, 1.0),
        ctx.inside_border(),
    ));
    push_button(
        ctx,
        FlowRect::new(x0, y, 56.0, FOOTER_H),
        Key::EditorCommonClear.t(ctx.locale),
        DatabaseViewAction::DatePickerClear,
        prims,
        hits,
    );
}

fn quick_select(
    ctx: &DbRenderCtx<'_>,
    (x, y): (f32, f32),
    mode: DatePickerMode,
    shown: (i32, u32),
    picked: Option<i64>,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let selected_month = picked.map(|day| {
        let (year, month, _) = civil_from_days(day);
        (year as i32, month)
    });
    let mut tile =
        |index: usize, width: f32, label: &str, selected: bool, year: i32, month: Option<u32>| {
            let stride = (7.0 * CELL_W - width) * 0.5;
            let tile = FlowRect::new(
                x + (index % 3) as f32 * stride,
                y + 26.0 + (index / 3) as f32 * 52.0,
                width,
                34.0,
            );
            let (ink, weight) = if selected {
                (ctx.palette.brand, 600.0)
            } else {
                (ctx.palette.text_primary, 400.0)
            };
            prims.push(ctx.single_line_clipped(
                label,
                InlineStyle::new(FONT_SANS, 15.0, weight, ink),
                tile.x,
                tile.y,
                tile.w,
                tile.h,
                InlineAlign::Center,
            ));
            hits.push(DatabaseAuthoringHit {
                rect: tile,
                kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::DatePickerChoose {
                    year,
                    month,
                }),
                scrolls_x: false,
            });
        };
    match mode {
        DatePickerMode::Months(year) => {
            for (index, label) in MONTH_SHORT.into_iter().enumerate() {
                let month = index as u32 + 1;
                tile(
                    index,
                    36.0,
                    label.t(ctx.locale),
                    selected_month == Some((year, month)),
                    year,
                    Some(month),
                );
            }
        }
        DatePickerMode::Years(cursor) => {
            for (index, year) in year_page(cursor).enumerate() {
                tile(index, 46.0, &year.to_string(), year == shown.0, year, None);
            }
        }
        DatePickerMode::Days => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_select_year_pages_match_the_calendar_limits() {
        assert_eq!(year_page(999), 1000..=1011);
        assert_eq!(year_page(2026), 2020..=2031);
        assert_eq!(year_page(2100), 2092..=2099);
        assert_eq!(step_month((1000, 1), -1), (1000, 1));
        assert_eq!(step_month((2099, 12), 1), (2099, 12));
    }

    #[test]
    fn month_grid_paging_and_shown_month_follow_the_civil_calendar() {
        // (month, delta, stepped)
        for (from, delta, to) in [
            ((2026, 12), 1, (2027, 1)),
            ((2026, 1), -1, (2025, 12)),
            ((2026, 6), -18, (2024, 12)),
            ((2026, 6), 0, (2026, 6)),
        ] {
            assert_eq!(step_month(from, delta), to, "{from:?} {delta:+}");
        }
        // (month, first grid day as (y, m, d), first-of-month slot)
        for (month, first, slot) in [
            ((2026, 12), (2026, 11, 29), 2),
            ((2026, 2), (2026, 2, 1), 0),
            ((2024, 3), (2024, 2, 25), 5),
        ] {
            let grid = month_grid(month);
            let (y, m, d) = civil_from_days(grid[0]);
            assert_eq!((y as i32, m, d), first, "{month:?}");
            assert_eq!(weekday_from_days(grid[0]), 0, "{month:?} starts on Sunday");
            assert_eq!(civil_from_days(grid[slot]).2, 1, "{month:?}");
            assert_eq!(grid[41] - grid[0], 41);
        }
        let today = days_from_civil(2026, 12, 2);
        let picked = days_from_civil(2025, 3, 9);
        assert_eq!(shown_month(None, None, today), (2026, 12));
        assert_eq!(shown_month(None, Some(picked), today), (2025, 3));
        assert_eq!(shown_month(Some((2030, 7)), Some(picked), today), (2030, 7));
    }
}
