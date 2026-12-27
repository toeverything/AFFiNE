//! Floating `Number Format >` submenu and top decimal-places bar (`0.27.5`
//! `number-format-bar.ts` + `formats.ts`).

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    ColumnAction, ColumnMenuState, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim,
    DbRenderCtx, MAX_NUMBER_DECIMALS, NumberFormat, effective_number_column_decimals,
    format_database_number, isolate_ltr,
};

pub(super) const DECREASE_DECIMAL_PLACES_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\"><path d=\"M0 10.5H3V13.5H0V10.5ZM18.09 22.41L16.305 20.625H24V18.375H16.305L18.09 16.59L16.5 15L12 19.5L16.5 24L18.09 22.41ZM13.5 9.375V4.125C13.5 1.845 11.655 0 9.375 0C7.095 0 5.25 1.845 5.25 4.125V9.375C5.25 11.655 7.095 13.5 9.375 13.5C11.655 13.5 13.5 11.655 13.5 9.375ZM11.25 9.375C11.25 10.41 10.41 11.25 9.375 11.25C8.34 11.25 7.5 10.41 7.5 9.375V4.125C7.5 3.09 8.34 2.25 9.375 2.25C10.41 2.25 11.25 3.09 11.25 4.125V9.375Z\" fill=\"#000\"/></svg>";

pub(super) const INCREASE_DECIMAL_PLACES_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\"><path d=\"M0 10.5H2.66176V13.5H0V10.5ZM13.3333 18H20V21H13.3333V18ZM22.6259 17.9356L24 19.5282L22.6312 21.0585L20 24V15L22.6259 17.9356ZM3.99019 4.4953C3.99019 2.01262 5.78279 0 7.98405 0C10.1898 0 11.9779 2.02109 11.9779 4.4953V9.0047C11.9779 11.4874 10.1853 13.5 7.98405 13.5C5.7783 13.5 3.99019 11.4789 3.99019 9.0047V4.4953ZM6 4.49786V9.00214C6 10.2525 6.89543 11.25 8 11.25C9.11227 11.25 10 10.2436 10 9.00214V4.49786C10 3.24754 9.10457 2.25 8 2.25C6.88773 2.25 6 3.2564 6 4.49786ZM13.3235 4.4953C13.3235 2.01262 15.1161 0 17.3174 0C19.5231 0 21.3113 2.02109 21.3113 4.4953V9.0047C21.3113 11.4874 19.5187 13.5 17.3174 13.5C15.1116 13.5 13.3235 11.4789 13.3235 9.0047V4.4953ZM15.3333 4.49786V9.00214C15.3333 10.2525 16.2288 11.25 17.3333 11.25C18.4456 11.25 19.3333 10.2436 19.3333 9.00214V4.49786C19.3333 3.24754 18.4379 2.25 17.3333 2.25C16.2211 2.25 15.3333 3.2564 15.3333 4.49786Z\" fill=\"#000\"/></svg>";

pub(super) const NUMBER_FORMAT_SUBMENU_WIDTH: f32 = 204.0;
pub(super) const NUMBER_FORMAT_BAR_HEIGHT: f32 = 36.0;
pub(super) const SUBMENU_ROW_H: f32 = 26.0;

/// Compute clamped submenu card height, visible row count, and vertical scroll limit for
/// `item_count` rows below a fixed `header_h` inside `viewport`.
pub(super) fn measure_column_submenu_vertical(
    item_count: usize,
    pad: f32,
    header_h: f32,
    viewport_h: f32,
) -> (f32, usize, f32) {
    let available = (viewport_h - 16.0).max(1.0);
    let fixed = pad * 2.0 + header_h;
    let body_budget = (available - fixed).max(0.0);
    let max_visible = (body_budget / SUBMENU_ROW_H).floor() as usize;
    let visible = item_count.min(max_visible);
    let sub_h = (fixed + visible as f32 * SUBMENU_ROW_H).min(available);
    let max_skip = item_count.saturating_sub(visible);
    (sub_h, visible, max_skip as f32 * SUBMENU_ROW_H)
}

/// Place a column-menu submenu card next to `menu_rect`, respecting `direction` and clamping to
/// `viewport` margins on both axes.
pub(super) fn place_column_submenu_rect(
    menu_rect: FlowRect,
    submenu_y: f32,
    sub_w: f32,
    sub_h: f32,
    viewport: FlowRect,
    is_rtl: bool,
) -> FlowRect {
    let right_x = menu_rect.right() + 4.0;
    let left_x = menu_rect.x - sub_w - 4.0;
    let fits_right = right_x + sub_w <= viewport.right() - 8.0;
    let fits_left = left_x >= viewport.x + 8.0;
    let min_x = viewport.x + 8.0;
    let max_x = (viewport.right() - 8.0 - sub_w).max(min_x);
    let (raw_x, sub_top) = if is_rtl {
        if fits_left {
            (left_x, submenu_y - 2.0)
        } else if fits_right {
            (right_x, submenu_y - 2.0)
        } else {
            (max_x, menu_rect.bottom() - sub_h)
        }
    } else if fits_right {
        (right_x, submenu_y - 2.0)
    } else if fits_left {
        (left_x, submenu_y - 2.0)
    } else {
        (min_x, menu_rect.bottom() - sub_h)
    };
    let sub_x = raw_x.clamp(min_x, max_x);
    let sub_y = sub_top
        .min((viewport.bottom() - 8.0 - sub_h).max(viewport.y + 8.0))
        .max(viewport.y + 8.0);
    FlowRect::new(sub_x, sub_y, sub_w, sub_h)
}

/// Paint the top decimal-places bar (`-` / `+` buttons, `( 1.00 )` sample, and `1px` divider)
/// inside `sub_rect` at `sy`.
pub(super) fn render_number_format_bar(
    ctx: &DbRenderCtx<'_>,
    menu: &ColumnMenuState,
    sub_rect: FlowRect,
    pad: f32,
    sy: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let decimals = ctx
        .data
        .columns
        .iter()
        .find(|c| c.id == menu.column_id)
        .map_or(0, |c| effective_number_column_decimals(&c.data));
    let bar_x = sub_rect.x + pad + 6.0;
    let bar_w = (sub_rect.w - 2.0 * (pad + 6.0)).max(1.0);
    let bar_right = bar_x + bar_w;
    let btn_size = 24.0;
    let (dec_rect, inc_rect, sample_x, sample_w, sample_align) = if ctx.direction.is_rtl() {
        let dec = FlowRect::new(bar_right - btn_size, sy, btn_size, btn_size);
        let inc = FlowRect::new(bar_right - btn_size * 2.0 - 4.0, sy, btn_size, btn_size);
        (
            dec,
            inc,
            bar_x,
            (inc.x - 4.0 - bar_x).max(1.0),
            InlineAlign::Left,
        )
    } else {
        let dec = FlowRect::new(bar_x, sy, btn_size, btn_size);
        let inc = FlowRect::new(bar_x + btn_size + 4.0, sy, btn_size, btn_size);
        (
            dec,
            inc,
            inc.right() + 4.0,
            (bar_right - (inc.right() + 4.0)).max(1.0),
            InlineAlign::Right,
        )
    };
    for (btn_rect, key, svg, delta, is_disabled) in [
        (
            dec_rect,
            "DecreaseDecimalPlacesIcon",
            DECREASE_DECIMAL_PLACES_SVG,
            -1_i8,
            decimals == 0,
        ),
        (
            inc_rect,
            "IncreaseDecimalPlacesIcon",
            INCREASE_DECIMAL_PLACES_SVG,
            1_i8,
            decimals >= MAX_NUMBER_DECIMALS,
        ),
    ] {
        let hovered = !is_disabled
            && ctx
                .pointer_in_view
                .is_some_and(|p| btn_rect.contains(f32::from(p.x), f32::from(p.y)));
        if hovered {
            prims.push(DatabasePrim::Quad {
                rect: btn_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(btn_rect.x + 4.0, btn_rect.y + 4.0, 16.0, 16.0),
            icon: IconPaint::inline_svg(key, svg),
            color: if is_disabled {
                ctx.palette.icon.opacity(0.4)
            } else {
                ctx.palette.icon
            },
        });
        hits.push(DatabaseAuthoringHit {
            rect: btn_rect,
            kind: DatabaseAuthoringHitKind::ColumnAction(ColumnAction::AdjustNumberDecimals {
                delta,
            }),
            scrolls_x: false,
        });
    }
    let formatted = format_database_number(1.0, "number", Some(decimals));
    let sample = isolate_ltr(&format!("(\u{00A0}{formatted}\u{00A0})"));
    prims.push(ctx.single_line_clipped(
        &sample,
        InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 400.0, ctx.palette.icon),
        sample_x,
        sy,
        sample_w,
        btn_size,
        sample_align,
    ));
    prims.push(DatabasePrim::Quad {
        rect: FlowRect::new(bar_x, sy + btn_size + 7.0, bar_w, 1.0),
        fill: Some(ctx.palette.border),
        border: None,
        radius: 0.0,
        dashed: false,
    });
}

/// Build the 9 `NumberFormat` menu rows in exact BlockSuite `0.27.5` `formats.ts` order.
pub(super) fn number_format_items(
    ctx: &DbRenderCtx<'_>,
    column_id: &str,
) -> Vec<(
    crate::i18n::Key,
    &'static str,
    bool,
    DatabaseAuthoringHitKind,
)> {
    let selected = ctx
        .data
        .columns
        .iter()
        .find(|col| col.id == column_id)
        .and_then(|col| col.data.get("format"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("number");
    NumberFormat::ALL
        .into_iter()
        .map(|(format, label, symbol)| {
            (
                label,
                symbol,
                format.wire() == selected,
                DatabaseAuthoringHitKind::ColumnAction(ColumnAction::SetNumberFormat(format)),
            )
        })
        .collect()
}

/// Paint visible rows of a column submenu (format or property-type picker) starting at `sy`,
/// honoring `ctx.direction` for logical start/end symbol and checkmark placement.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_column_submenu_rows(
    ctx: &DbRenderCtx<'_>,
    items: Vec<(
        crate::i18n::Key,
        &'static str,
        bool,
        DatabaseAuthoringHitKind,
    )>,
    format_open: bool,
    sub_rect: FlowRect,
    pad: f32,
    mut sy: f32,
    visible_count: usize,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let max_skip = items.len().saturating_sub(visible_count);
    let skip = ((ctx.ui_state.authoring.column_submenu_scroll_y / SUBMENU_ROW_H).round() as usize)
        .min(max_skip);
    let is_rtl = ctx.direction.is_rtl();
    for (label, icon, active, kind) in items.into_iter().skip(skip).take(visible_count) {
        let item_rect = FlowRect::new(
            sub_rect.x + pad,
            sy,
            (sub_rect.w - 2.0 * pad).max(1.0),
            SUBMENU_ROW_H,
        );
        let hovered = ctx
            .pointer_in_view
            .is_some_and(|p| item_rect.contains(f32::from(p.x), f32::from(p.y)));
        if active || hovered {
            prims.push(DatabasePrim::Quad {
                rect: item_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let ink = if active {
            ctx.palette.brand
        } else {
            ctx.palette.icon
        };
        let (icon_x, label_x, check_x, label_align) = if is_rtl {
            (
                item_rect.right() - 22.0,
                item_rect.x + 22.0,
                item_rect.x + 6.0,
                InlineAlign::Right,
            )
        } else {
            (
                item_rect.x + 6.0,
                item_rect.x + 26.0,
                item_rect.right() - 20.0,
                InlineAlign::Left,
            )
        };
        if format_open {
            prims.push(ctx.single_line_clipped(
                icon,
                InlineStyle::new(FONT_SANS, 14.0, 500.0, ink),
                icon_x,
                item_rect.y,
                16.0,
                SUBMENU_ROW_H,
                if is_rtl {
                    InlineAlign::Right
                } else {
                    InlineAlign::Left
                },
            ));
        } else {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(
                    if is_rtl {
                        item_rect.right() - 20.0
                    } else {
                        item_rect.x + 6.0
                    },
                    item_rect.y + 6.0,
                    14.0,
                    14.0,
                ),
                icon: IconPaint::named(icon),
                color: ink,
            });
        }
        prims.push(ctx.single_line_clipped(
            label.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                if active { 500.0 } else { 400.0 },
                if active {
                    ctx.palette.brand
                } else {
                    ctx.palette.text_primary
                },
            ),
            label_x,
            item_rect.y,
            (item_rect.w - 48.0).max(1.0),
            SUBMENU_ROW_H,
            label_align,
        ));
        if active {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(check_x, item_rect.y + 6.0, 14.0, 14.0),
                icon: IconPaint::from_def(&ui_tokens::icons::DONE),
                color: ink,
            });
        }
        hits.push(DatabaseAuthoringHit {
            rect: item_rect,
            kind,
            scrolls_x: false,
        });
        sy += SUBMENU_ROW_H;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_place_inline_svgs_are_valid_monochrome_documents() {
        for (name, svg) in [
            ("DecreaseDecimalPlacesIcon", DECREASE_DECIMAL_PLACES_SVG),
            ("IncreaseDecimalPlacesIcon", INCREASE_DECIMAL_PLACES_SVG),
        ] {
            let paint = IconPaint::inline_svg(name, svg);
            let s = paint.svg_str();
            assert!(s.starts_with("<svg "), "{name}: {s}");
            assert!(s.ends_with("</svg>"), "{name}: {s}");
            assert!(s.contains("<path "), "{name}: {s}");
            assert!(!s.contains("currentColor"), "{name}: {s}");
        }
    }
}
