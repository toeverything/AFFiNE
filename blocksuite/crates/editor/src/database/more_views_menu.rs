//! Desktop `"N More"` database views overflow popover, aligned with BlockSuite `0.27.5`
//! `views-view.ts` (`_showMore`): lists every view in natural order with its mode icon,
//! active selection highlight, and writable trailing `⋯` trigger (`OpenViewMenu`), followed
//! by a divider and writable `Plus` + `"Create <View>"` actions (`CreateView`). Long lists
//! cap their height to the viewport and scroll vertically with strict row-level clipping.

use blocksuite_playground_doc::read::{DatabaseData, DatabaseView, DatabaseViewMode};
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    authoring::{DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    render::{DatabasePrim, DbRenderCtx},
    render_chrome::view_icon_name,
    view_tabs::tab_label_for,
};

const MENU_PAD: f32 = 4.0;
const ITEM_H: f32 = 30.0;
const DIVIDER_H: f32 = 9.0;
const ICON_SIZE: f32 = 14.0;
const MORE_BTN_SIZE: f32 = 24.0;
const MENU_MAX_W: f32 = 200.0;
const MENU_MIN_W: f32 = 140.0;
const CLIP_EPS: f32 = 0.5;

const CREATE_VIEW_ITEMS: [(Key, DatabaseViewMode); 3] = [
    (
        Key::EditorDatabaseViewTabsCreateTableView,
        DatabaseViewMode::Table,
    ),
    (
        Key::EditorDatabaseViewTabsCreateKanbanView,
        DatabaseViewMode::Kanban,
    ),
    (
        Key::EditorDatabaseViewTabsCreateCalendarView,
        DatabaseViewMode::Calendar,
    ),
];

fn content_height(data: &DatabaseData, writable: bool) -> f32 {
    let views_h = data.views.len() as f32 * ITEM_H;
    let create_h = if writable {
        DIVIDER_H + CREATE_VIEW_ITEMS.len() as f32 * ITEM_H
    } else {
        0.0
    };
    views_h + create_h + 2.0 * MENU_PAD
}

/// Maximum vertical scroll offset (logical px) for the Desktop `"N More"` popover.
pub fn more_views_scroll_limit(data: &DatabaseData, panel_height: f32, writable: bool) -> f32 {
    (content_height(data, writable) - panel_height).max(0.0)
}

/// Measure the `"N More"` views popover in screen-space logical pixels, capped to `max_height`.
pub(super) fn measure_more_views_popover(
    data: &DatabaseData,
    width_limit: f32,
    max_height: f32,
    writable: bool,
) -> (f32, f32) {
    let menu_w = MENU_MAX_W.min((width_limit - 16.0).max(MENU_MIN_W));
    let min_h = ITEM_H + 2.0 * MENU_PAD;
    let menu_h = content_height(data, writable).min(max_height.max(min_h));
    (menu_w, menu_h)
}

/// Paint the `"N More"` views popover and emit hit targets only for rows inside the visible band.
pub(super) fn render_more_views_popover_at(
    ctx: &DbRenderCtx<'_>,
    active_view: &DatabaseView,
    menu_rect: FlowRect,
    scroll_y: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let writable = !ctx.mobile_readonly;
    let is_rtl = ctx.direction.is_rtl();
    let row_w = (menu_rect.w - 2.0 * MENU_PAD).max(1.0);
    let clip_top = menu_rect.y + MENU_PAD;
    let clip_bottom = (menu_rect.bottom() - MENU_PAD).max(clip_top);
    let scroll_limit = more_views_scroll_limit(ctx.data, menu_rect.h, writable);
    let scroll_y = scroll_y.clamp(0.0, scroll_limit);

    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });

    for (row_idx, view) in ctx.data.views.iter().enumerate() {
        let row_y = clip_top + row_idx as f32 * ITEM_H - scroll_y;
        if row_y < clip_top - CLIP_EPS || row_y + ITEM_H > clip_bottom + CLIP_EPS {
            continue;
        }
        let is_active = view.id == active_view.id;
        let label = tab_label_for(view, ctx.locale);
        let item_rect = FlowRect::new(menu_rect.x + MENU_PAD, row_y, row_w, ITEM_H);
        if is_active {
            prims.push(DatabasePrim::Quad {
                rect: item_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }

        let icon_x = if is_rtl {
            item_rect.right() - 8.0 - ICON_SIZE
        } else {
            item_rect.x + 8.0
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                icon_x,
                item_rect.y + (ITEM_H - ICON_SIZE) * 0.5,
                ICON_SIZE,
                ICON_SIZE,
            ),
            icon: IconPaint::named(view_icon_name(&view.mode)),
            color: if is_active {
                ctx.palette.text_primary
            } else {
                ctx.palette.icon
            },
        });

        let end_reserve = if writable { MORE_BTN_SIZE + 6.0 } else { 8.0 };
        let start_reserve = 8.0 + ICON_SIZE + 8.0;
        let text_w = (item_rect.w - start_reserve - end_reserve).max(1.0);
        let row_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            if is_active { 500.0 } else { 400.0 },
            ctx.palette.text_primary,
        );
        let (_, row_layout) = ctx.truncate_text(label, row_style, text_w, ITEM_H);
        let text_clip_x = if is_rtl {
            item_rect.x + end_reserve
        } else {
            item_rect.x + start_reserve
        };
        let text_x = if is_rtl {
            text_clip_x + (text_w - row_layout.width).max(0.0)
        } else {
            text_clip_x
        };
        prims.push(DatabasePrim::Text {
            x: text_x,
            y: item_rect.y,
            layout: row_layout,
            clip: Some(FlowRect::new(text_clip_x, item_rect.y, text_w, ITEM_H)),
        });

        // Push the row switch hit first and the trailing `⋯` trigger second so reverse-order
        // hit-testing routes clicks on `⋯` to `OpenViewMenu` and clicks elsewhere to `SwitchView`.
        hits.push(DatabaseAuthoringHit {
            rect: item_rect,
            kind: DatabaseAuthoringHitKind::SwitchView {
                view_id: view.id.clone(),
            },
            scrolls_x: false,
        });

        if writable {
            let more_x = if is_rtl {
                item_rect.x + 3.0
            } else {
                item_rect.right() - 3.0 - MORE_BTN_SIZE
            };
            let more_rect = FlowRect::new(
                more_x,
                item_rect.y + (ITEM_H - MORE_BTN_SIZE) * 0.5,
                MORE_BTN_SIZE,
                MORE_BTN_SIZE,
            );
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(
                    more_rect.x + (MORE_BTN_SIZE - ICON_SIZE) * 0.5,
                    more_rect.y + (MORE_BTN_SIZE - ICON_SIZE) * 0.5,
                    ICON_SIZE,
                    ICON_SIZE,
                ),
                icon: IconPaint::from_def(&icons::MORE_HORIZONTAL),
                color: ctx.palette.icon,
            });
            hits.push(DatabaseAuthoringHit {
                rect: more_rect,
                kind: DatabaseAuthoringHitKind::OpenViewMenu {
                    view_id: view.id.clone(),
                },
                scrolls_x: false,
            });
        }
    }

    if !writable {
        return;
    }

    let div_y = clip_top + ctx.data.views.len() as f32 * ITEM_H + 4.0 - scroll_y;
    if div_y >= clip_top - CLIP_EPS && div_y + 1.0 <= clip_bottom + CLIP_EPS {
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(menu_rect.x + MENU_PAD, div_y, row_w, 1.0),
            fill: Some(ctx.palette.border),
            border: None,
            radius: 0.0,
            dashed: false,
        });
    }

    let start_reserve = 8.0 + ICON_SIZE + 8.0;
    let text_w = (row_w - start_reserve - 8.0).max(1.0);
    let create_style = InlineStyle::new(
        FONT_SANS,
        TYPOGRAPHY.font_xs_px + 1.0,
        400.0,
        ctx.palette.text_primary,
    );
    for (idx, (key, mode)) in CREATE_VIEW_ITEMS.iter().enumerate() {
        let row_y = div_y + 5.0 + idx as f32 * ITEM_H;
        if row_y < clip_top - CLIP_EPS || row_y + ITEM_H > clip_bottom + CLIP_EPS {
            continue;
        }
        let item_rect = FlowRect::new(menu_rect.x + MENU_PAD, row_y, row_w, ITEM_H);
        let icon_x = if is_rtl {
            item_rect.right() - 8.0 - ICON_SIZE
        } else {
            item_rect.x + 8.0
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                icon_x,
                item_rect.y + (ITEM_H - ICON_SIZE) * 0.5,
                ICON_SIZE,
                ICON_SIZE,
            ),
            icon: IconPaint::from_def(&icons::PLUS),
            color: ctx.palette.icon,
        });
        let (_, layout) =
            ctx.truncate_text(key.t(ctx.locale), create_style.clone(), text_w, ITEM_H);
        let text_clip_x = if is_rtl {
            item_rect.x + 8.0
        } else {
            item_rect.x + start_reserve
        };
        let text_x = if is_rtl {
            text_clip_x + (text_w - layout.width).max(0.0)
        } else {
            text_clip_x
        };
        prims.push(DatabasePrim::Text {
            x: text_x,
            y: item_rect.y,
            layout,
            clip: Some(FlowRect::new(text_clip_x, item_rect.y, text_w, ITEM_H)),
        });
        hits.push(DatabaseAuthoringHit {
            rect: item_rect,
            kind: DatabaseAuthoringHitKind::CreateView { mode: mode.clone() },
            scrolls_x: false,
        });
    }
}
