//! Shared UI chrome helpers for `New sort`, `Sort`, `New filter`, and `Filter group` popovers.

use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim, DatabaseViewAction, DbRenderCtx,
    ROW_MENU_ITEM_H, panels::push_back,
};

const PANEL_PAD: f32 = 8.0;
const HEADER_H: f32 = 24.0;

pub(super) fn is_hovered(ctx: &DbRenderCtx<'_>, rect: FlowRect) -> bool {
    !ctx.form_factor.is_touch_form_factor()
        && ctx
            .pointer_in_view
            .is_some_and(|p| rect.contains(p.x.into(), p.y.into()))
}

pub(super) fn render_panel_header(
    ctx: &DbRenderCtx<'_>,
    panel_rect: FlowRect,
    title: &str,
    back_hit: Option<DatabaseAuthoringHitKind>,
    show_close: bool,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> f32 {
    let y = panel_rect.y + 4.0;
    let rtl = ctx.direction.is_rtl();
    let mut left_x = panel_rect.x + 10.0;
    let mut right_limit = panel_rect.right() - PANEL_PAD;

    if let Some(kind) = back_hit {
        let bx = if rtl {
            panel_rect.right() - 30.0
        } else {
            panel_rect.x + 6.0
        };
        if kind == DatabaseAuthoringHitKind::View(DatabaseViewAction::ToggleViewOptions) {
            push_back(ctx, bx, y, prims, hits);
        } else {
            let rect = FlowRect::new(bx, y, 24.0, 24.0);
            if is_hovered(ctx, rect) {
                prims.push(DatabasePrim::Quad {
                    rect,
                    fill: Some(ctx.palette.hover),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(bx + 4.0, y + 4.0, 16.0, 16.0),
                icon: IconPaint::from_def(&icons::ARROW_LEFT_SMALL),
                color: ctx.palette.icon,
            });
            hits.push(DatabaseAuthoringHit {
                rect,
                kind,
                scrolls_x: false,
            });
        }
        if rtl {
            right_limit = panel_rect.right() - 34.0;
        } else {
            left_x = panel_rect.x + 34.0;
        }
    }

    if show_close {
        let cx = if rtl {
            panel_rect.x + 6.0
        } else {
            right_limit - 22.0
        };
        let close_rect = FlowRect::new(cx, y + 1.0, 22.0, 22.0);
        if is_hovered(ctx, close_rect) {
            prims.push(DatabasePrim::Quad {
                rect: close_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(close_rect.x + 4.0, close_rect.y + 4.0, 14.0, 14.0),
            icon: IconPaint::from_def(&icons::CLOSE),
            color: ctx.palette.text_secondary,
        });
        hits.push(DatabaseAuthoringHit {
            rect: close_rect,
            kind: DatabaseAuthoringHitKind::ToolbarClosePanel,
            scrolls_x: false,
        });
        if rtl {
            left_x = left_x.max(panel_rect.x + 32.0);
        } else {
            right_limit -= 26.0;
        }
    }

    let title_w = (right_limit - left_x).max(1.0);
    let align = if rtl {
        InlineAlign::Right
    } else {
        InlineAlign::Left
    };
    prims.push(ctx.single_line_clipped(
        title,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            600.0,
            ctx.palette.text_primary,
        ),
        left_x,
        y,
        title_w,
        HEADER_H,
        align,
    ));

    y + HEADER_H
}

pub(super) fn render_dropdown_button(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    icon: Option<IconPaint>,
    label: &str,
    active: bool,
    kind: DatabaseAuthoringHitKind,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let hovered = is_hovered(ctx, rect);
    prims.push(DatabasePrim::Quad {
        rect,
        fill: (active || hovered).then_some(ctx.palette.hover),
        border: Some(if active {
            ctx.palette.brand
        } else {
            ctx.inside_border()
        }),
        radius: 4.0,
        dashed: false,
    });
    let rtl = ctx.direction.is_rtl();
    let mut tx = rect.x + 8.0;
    let mut tr = rect.right() - 22.0;
    if let Some(icon_paint) = icon {
        let ix = if rtl {
            rect.right() - 20.0
        } else {
            rect.x + 7.0
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(ix, rect.y + 6.0, 14.0, 14.0),
            icon: icon_paint,
            color: ctx.palette.icon,
        });
        if rtl {
            tr = rect.right() - 24.0;
        } else {
            tx = rect.x + 25.0;
        }
    }
    let chev_x = if rtl {
        rect.x + 6.0
    } else {
        rect.right() - 18.0
    };
    if rtl {
        tx = rect.x + 22.0;
    }
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(chev_x, rect.y + 7.0, 12.0, 12.0),
        icon: IconPaint::from_def(&icons::ARROW_DOWN_SMALL),
        color: ctx.palette.text_secondary,
    });
    prims.push(ctx.single_line_clipped(
        label,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        ),
        tx,
        rect.y,
        (tr - tx).max(1.0),
        rect.h,
        if rtl {
            InlineAlign::Right
        } else {
            InlineAlign::Left
        },
    ));
    hits.push(DatabaseAuthoringHit {
        rect,
        kind,
        scrolls_x: false,
    });
}

pub(super) fn render_selectable_row(
    ctx: &DbRenderCtx<'_>,
    menu_rect: FlowRect,
    y: f32,
    icon: Option<IconPaint>,
    label: &str,
    selected: bool,
    kind: DatabaseAuthoringHitKind,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let row_rect = FlowRect::new(
        menu_rect.x + 4.0,
        y,
        (menu_rect.w - 8.0).max(1.0),
        ROW_MENU_ITEM_H,
    );
    if is_hovered(ctx, row_rect) {
        prims.push(DatabasePrim::Quad {
            rect: row_rect,
            fill: Some(ctx.palette.hover),
            border: None,
            radius: 4.0,
            dashed: false,
        });
    }
    let rtl = ctx.direction.is_rtl();
    let mut tx = row_rect.x + 8.0;
    let mut tr = row_rect.right() - if selected { 26.0 } else { 8.0 };
    if let Some(icon_paint) = icon {
        let ix = if rtl {
            row_rect.right() - 22.0
        } else {
            row_rect.x + 8.0
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(ix, y + 6.0, 15.0, 15.0),
            icon: icon_paint,
            color: ctx.palette.icon,
        });
        if rtl {
            tr = row_rect.right() - 28.0;
        } else {
            tx = row_rect.x + 29.0;
        }
    }
    if selected {
        let check_x = if rtl {
            row_rect.x + 6.0
        } else {
            row_rect.right() - 22.0
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(check_x, y + 6.0, 15.0, 15.0),
            icon: IconPaint::from_def(&icons::DONE),
            color: ctx.palette.brand,
        });
        if rtl {
            tx = row_rect.x + 26.0;
        }
    }
    prims.push(ctx.single_line_clipped(
        label,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            if selected { 600.0 } else { 500.0 },
            ctx.palette.text_primary,
        ),
        tx,
        y,
        (tr - tx).max(1.0),
        ROW_MENU_ITEM_H,
        if rtl {
            InlineAlign::Right
        } else {
            InlineAlign::Left
        },
    ));
    hits.push(DatabaseAuthoringHit {
        rect: row_rect,
        kind,
        scrolls_x: false,
    });
}
