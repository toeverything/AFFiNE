//! Calendar placeholders of `0.27.5` `calendar/pc/view.ts` and `pc/styles.ts`: the setup state
//! of a view without a date property (`renderCalendar(true)` under `.calendar-setup`) and the
//! empty month hint (`renderEmptyMonthHint`).

use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, Palette},
};

use super::{
    CalendarMonthLayout, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitKind,
    DatabaseHitTarget, DatabaseViewAction,
    render::{DatabasePrim, DbRenderCtx},
};

/// `.calendar-setup-wrap .calendar-shell { filter: grayscale(1) }`: the skeleton grid has no
/// brand color.
pub(super) fn setup_palette(palette: Palette) -> Palette {
    Palette {
        brand: palette.brand.grayscale(),
        ..palette
    }
}

/// Finishes the setup skeleton of `area`. The skeleton takes no pointer input
/// (`pointer-events: none`) and fades to `opacity: 0.55`. The `Select or create date property`
/// button is centered over it and opens the date property menu. Without `writable` the button
/// has no target.
pub(super) fn finish_calendar_setup(
    ctx: &DbRenderCtx<'_>,
    writable: bool,
    area: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    hits.clear();
    authoring_hits.clear();
    prims.push(DatabasePrim::Quad {
        rect: area,
        fill: Some(ctx.palette.background.opacity(0.45)),
        border: None,
        radius: 0.0,
        dashed: false,
    });
    // `.calendar-setup button`: 32 px tall, 7 px / 12 px padding, a 16 px icon, a 6 px gap, and
    // 12 px / 20 px text. A narrow view wraps the text instead of cutting it.
    let label = Key::EditorDatabaseCalendarSelectOrCreateDateProperty.t(ctx.locale);
    let style = InlineStyle::new(FONT_SANS, 12.0, 500.0, ctx.palette.text_primary);
    let chrome_w = 12.0 + 16.0 + 6.0 + 12.0;
    let max_text_w = (area.w - 32.0 - chrome_w).max(1.0);
    let natural = ctx.inline(label, style.clone(), f32::MAX, 20.0, InlineAlign::Left);
    let wrapped = natural.content_width() > max_text_w;
    let text = if wrapped {
        ctx.inline(label, style, max_text_w, 20.0, InlineAlign::Center)
    } else {
        natural
    };
    let text_w = text.content_width().min(max_text_w);
    // Wrapped lines are centered in `max_text_w`.
    let shift = if wrapped {
        (max_text_w - text_w) * 0.5
    } else {
        0.0
    };
    let w = chrome_w + text_w;
    let h = (text.height() + 12.0).max(32.0);
    let rect = FlowRect::new(
        area.x + ((area.w - w) * 0.5).max(0.0),
        area.y + ((area.h - h) * 0.5).max(0.0),
        w,
        h,
    );
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.border),
        radius: 6.0,
        dashed: false,
    });
    let rtl = ctx.direction.is_rtl();
    let (icon_x, text_x) = if rtl {
        (rect.right() - 28.0, rect.x + 12.0)
    } else {
        (rect.x + 12.0, rect.x + 34.0)
    };
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(icon_x, rect.y + (h - 16.0) * 0.5, 16.0, 16.0),
        icon: IconPaint::from_def(&icons::TODAY),
        color: ctx.palette.icon,
    });
    prims.push(DatabasePrim::Text {
        x: text_x - shift,
        y: rect.y + (h - text.height()) * 0.5,
        layout: text,
        clip: None,
    });
    if writable {
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalendarSetup),
            scrolls_x: false,
        });
    }
}

/// Whether no entry and no range covers a day of the shown month (`currentMonthEmpty`).
pub(super) fn calendar_month_is_empty(layout: &CalendarMonthLayout) -> bool {
    layout.weeks.iter().enumerate().all(|(week_index, week)| {
        week.iter().enumerate().all(|(day, cell)| {
            !cell.in_month
                || (cell.entries.is_empty()
                    && !layout.segments.iter().any(|segment| {
                        segment.week_index == week_index
                            && (segment.start_index..segment.start_index + segment.span)
                                .contains(&day)
                    }))
        })
    })
}

/// Whether the empty month hint was closed: in this view state, or as `0.27.5` stores it in
/// the view (`ui.emptyMonthHintDismissed`).
pub(super) fn calendar_empty_hint_dismissed(ctx: &DbRenderCtx<'_>) -> bool {
    ctx.ui_state
        .calendar_empty_hint_dismissed_views
        .contains(&ctx.view.id)
        || ctx
            .view
            .ui
            .as_ref()
            .and_then(|ui| ui.get("emptyMonthHintDismissed"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
}

/// Paints the empty month hint over the top of the grid: 44 px below the calendar top, 8 px in
/// from both grid edges, at least 36 px tall. `+ New row` creates a row on `create_day`; without
/// `writable` the hint shows only the close button. The hint takes the presses on it, so they
/// do not reach the days under it.
pub(super) fn push_calendar_empty_hint(
    ctx: &DbRenderCtx<'_>,
    writable: bool,
    grid: FlowRect,
    create_day: i64,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
) {
    let rect = FlowRect::new(grid.x + 8.0, grid.y + 44.0, (grid.w - 16.0).max(1.0), 36.0);
    hits.push(DatabaseHitTarget {
        rect,
        kind: DatabaseHitKind::CalendarEmptyHint,
        scrolls_x: false,
    });
    let brand = ctx.palette.brand;
    // `color-mix(background 92%, primary)` with a `primary 18%` border.
    for (fill, border) in [
        (ctx.palette.background, None),
        (brand.opacity(0.08), Some(brand.opacity(0.18))),
    ] {
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(fill),
            border,
            radius: 6.0,
            dashed: false,
        });
    }
    // Logical start offsets inside the hint, mirrored in RTL.
    let at = |start: f32, w: f32| {
        if ctx.direction.is_rtl() {
            rect.right() - start - w
        } else {
            rect.x + start
        }
    };
    let align = if ctx.direction.is_rtl() {
        InlineAlign::Right
    } else {
        InlineAlign::Left
    };
    let text_y = rect.y + 9.0;
    let button_y = rect.y + 6.0;
    let mut end = rect.w - 8.0 - 24.0;
    let close = FlowRect::new(at(end, 24.0), button_y, 24.0, 24.0);
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(close.x + 5.0, close.y + 5.0, 14.0, 14.0),
        icon: IconPaint::from_def(&icons::CLOSE),
        color: ctx.palette.icon,
    });
    hits.push(DatabaseHitTarget {
        rect: close,
        kind: DatabaseHitKind::CalendarEmptyHintDismiss {
            view_id: ctx.view.id.clone(),
        },
        scrolls_x: false,
    });
    if writable {
        let label = Key::EditorDatabaseCalendarNewRow.t(ctx.locale);
        let label = label.strip_prefix("+ ").unwrap_or(label);
        let style = InlineStyle::new(FONT_SANS, 12.0, 500.0, brand);
        let label_w = ctx
            .inline(label, style.clone(), f32::MAX, 18.0, InlineAlign::Left)
            .content_width()
            .ceil();
        let w = 8.0 + 14.0 + 4.0 + label_w + 8.0;
        end -= 4.0 + w;
        let button = FlowRect::new(at(end, w), button_y, w, 24.0);
        prims.push(DatabasePrim::Quad {
            rect: button,
            fill: Some(brand.opacity(0.10)),
            border: None,
            radius: 5.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(at(end + 8.0, 14.0), button_y + 5.0, 14.0, 14.0),
            icon: IconPaint::from_def(&icons::PLUS),
            color: brand,
        });
        prims.push(ctx.single_line_clipped(
            label,
            style,
            at(end + 26.0, label_w),
            button_y + 3.0,
            label_w,
            18.0,
            align,
        ));
        hits.push(DatabaseHitTarget {
            rect: button,
            kind: DatabaseHitKind::CalendarEmptyHintNewRow {
                day_index: create_day,
            },
            scrolls_x: false,
        });
    }
    // Title (`flex: 0 0 auto`) and the body, cut with `…` before the actions.
    let copy_w = (end - 12.0 - 12.0).max(1.0);
    let title = Key::EditorDatabaseCalendarEmptyTitle.t(ctx.locale);
    let title_style = InlineStyle::new(FONT_SANS, 12.0, 600.0, ctx.palette.text_primary);
    let title_w = ctx
        .inline(
            title,
            title_style.clone(),
            f32::MAX,
            18.0,
            InlineAlign::Left,
        )
        .content_width()
        .ceil()
        .min(copy_w);
    prims.push(ctx.single_line_clipped(
        title,
        title_style,
        at(12.0, title_w),
        text_y,
        title_w,
        18.0,
        align,
    ));
    let body_w = copy_w - title_w - 8.0;
    if body_w > 1.0 {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseCalendarEmptyDescription.t(ctx.locale),
            InlineStyle::new(FONT_SANS, 12.0, 400.0, ctx.palette.text_secondary),
            at(12.0 + title_w + 8.0, body_w),
            text_y,
            body_w,
            18.0,
            align,
        ));
    }
}
