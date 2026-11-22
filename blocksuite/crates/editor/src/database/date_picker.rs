//! `Date` cell picker popover (`0.27.5` `date-picker`): a month header with `Today` and month
//! paging, a Sunday-first `7 × 6` day grid that marks today and the picked day, and `Clear`.

use blocksuite_playground_doc::read::DatabaseCellValue;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle, civil_from_days},
    theme::{FONT_SANS, TYPOGRAPHY},
};

use super::{
    ActiveCellEditor, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseViewAction,
    days_from_civil, local_day_index,
    render::{DatabasePrim, DbRenderCtx},
    weekday_from_days,
};

const PAD: f32 = 10.0;
const HEADER_H: f32 = 32.0;
const WEEKDAY_H: f32 = 24.0;
const CELL_W: f32 = 32.0;
const CELL_H: f32 = 30.0;
const FOOTER_H: f32 = 30.0;

const MONTHS: [&str; 12] = [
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
const WEEKDAYS: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];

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
pub(super) fn shown_month(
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
pub(super) fn step_month((year, month): (i32, u32), delta: i32) -> (i32, u32) {
    let total = year * 12 + month as i32 - 1 + delta;
    (total.div_euclid(12), total.rem_euclid(12) as u32 + 1)
}

/// The 42 day indexes of the Sunday-first grid that shows `(year, month)`.
pub(super) fn month_grid((year, month): (i32, u32)) -> [i64; 42] {
    let first = days_from_civil(year, month, 1);
    let start = first - i64::from(weekday_from_days(first));
    std::array::from_fn(|i| start + i as i64)
}

pub(super) fn measure_date_picker() -> (f32, f32) {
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
    prims.push(ctx.single_line_clipped(
        label,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            500.0,
            ctx.palette.text_secondary,
        ),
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

    // 1. Header: `December 2026` with `Today`, `<` and `>`.
    prims.push(ctx.single_line_clipped(
        &format!("{} {}", MONTHS[month.1 as usize - 1], month.0),
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            600.0,
            ctx.palette.text_primary,
        ),
        x0 + 4.0,
        y,
        7.0 * CELL_W - 112.0,
        HEADER_H,
        InlineAlign::Left,
    ));
    let right = x0 + 7.0 * CELL_W;
    let nav_y = y + (HEADER_H - 24.0) * 0.5;
    push_button(
        ctx,
        FlowRect::new(right - 108.0, nav_y, 52.0, 24.0),
        "Today",
        DatabaseViewAction::DatePickerToday,
        prims,
        hits,
    );
    push_button(
        ctx,
        FlowRect::new(right - 52.0, nav_y, 24.0, 24.0),
        "‹",
        DatabaseViewAction::DatePickerStepMonth { delta: -1 },
        prims,
        hits,
    );
    push_button(
        ctx,
        FlowRect::new(right - 26.0, nav_y, 24.0, 24.0),
        "›",
        DatabaseViewAction::DatePickerStepMonth { delta: 1 },
        prims,
        hits,
    );
    y += HEADER_H;

    // 2. Weekday labels.
    for (i, label) in WEEKDAYS.iter().enumerate() {
        prims.push(ctx.single_line_clipped(
            label,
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
        "Clear",
        DatabaseViewAction::DatePickerClear,
        prims,
        hits,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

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
