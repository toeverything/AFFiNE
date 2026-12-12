//! Row / card and Kanban lane `…` context menu popovers, their popover anchors, and the
//! desktop `+` add-view trigger.

use crate::{
    block_flow::{FlowRect, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePopoverAnchor, DatabasePrim,
    DbRenderCtx, InlineAxis, LaneMenuState, RowMenuState, UNGROUPS_KEY,
    group_view_rows_with_titles, resolve_effective_group_by,
};

pub(in crate::database) const ROW_MENU_W: f32 = 176.0;
pub(in crate::database) const ROW_MENU_ITEM_H: f32 = 30.0;
pub(in crate::database) const ROW_MENU_PAD: f32 = 4.0;

/// Paint touch row actions and emit their hit targets in the same scroll space as the row.
#[allow(clippy::too_many_arguments)]
pub(in crate::database) fn push_touch_row_ops(
    ctx: &DbRenderCtx<'_>,
    row_id: &str,
    bucket_key: Option<&str>,
    host_rect: FlowRect,
    top: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
) {
    if !ctx.form_factor.is_touch_form_factor()
        || ctx.mobile_readonly
        || ctx
            .ui_state
            .authoring
            .active_cell
            .as_ref()
            .is_some_and(|cell| cell.row_id == row_id)
    {
        return;
    }

    use DatabaseAuthoringHitKind as Hit;
    use ui_tokens::icons;

    let rtl = ctx.direction.is_rtl();
    let menu_x = if rtl {
        host_rect.x + 8.0
    } else {
        host_rect.right() - 32.0
    };
    let menu = FlowRect::new(menu_x, top, 24.0, 24.0);
    let peek = menu.translated(if rtl { 28.0 } else { -28.0 }, 0.0);
    if ctx
        .ui_state
        .authoring
        .row_menu
        .as_ref()
        .is_some_and(|m| m.row_id == row_id && m.origin_bucket_key.as_deref() == bucket_key)
    {
        *popover_anchor = Some(DatabasePopoverAnchor {
            rect: menu,
            scrolls_x: true,
        });
    }
    for (rect, icon, kind) in [
        (
            peek,
            &icons::CENTER_PEEK,
            Hit::OpenRowPeek {
                row_id: row_id.to_string(),
            },
        ),
        (
            menu,
            &icons::MORE_HORIZONTAL,
            Hit::OpenRowMenu {
                row_id: row_id.to_string(),
                origin_bucket_key: bucket_key.map(str::to_string),
            },
        ),
    ] {
        // Leave room to edit the title in a narrow column. More still offers Expand Row.
        if bucket_key.is_none() && host_rect.w < 100.0 && rect == peek {
            continue;
        }
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(ctx.palette.background),
            border: Some(ui::Hsla::from(ui::rgb(0x424149)).opacity(0.14)),
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(rect.x + 4.0, rect.y + 4.0, 16.0, 16.0),
            icon: IconPaint::from_def(icon),
            color: ctx.palette.icon,
        });
        hits.push(DatabaseAuthoringHit {
            rect,
            kind,
            scrolls_x: true,
        });
    }
}

pub(in crate::database) fn push_menu_item(
    ctx: &DbRenderCtx<'_>,
    menu_rect: FlowRect,
    y: f32,
    label: &str,
    icon: Option<IconPaint>,
    kind: DatabaseAuthoringHitKind,
    is_destructive: bool,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let item_rect = FlowRect::new(
        menu_rect.x + ROW_MENU_PAD,
        y,
        (menu_rect.w - ROW_MENU_PAD * 2.0).max(1.0),
        ROW_MENU_ITEM_H,
    );
    let (bg, icon_color, ink) = ctx.menu_item_colors(item_rect, is_destructive);
    if let Some(fill) = bg {
        prims.push(DatabasePrim::Quad {
            rect: item_rect,
            fill: Some(fill),
            border: None,
            radius: 4.0,
            dashed: false,
        });
    }
    let inset = if icon.is_some() { 28.0 } else { 8.0 };
    if let Some(icon) = icon {
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(item_rect.x + 8.0, item_rect.y + 8.0, 14.0, 14.0),
            icon,
            color: icon_color,
        });
    }
    let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink);
    let (_, layout) = ctx.truncate_text(
        label,
        style,
        (item_rect.w - inset - 8.0).max(1.0),
        ROW_MENU_ITEM_H,
    );
    prims.push(DatabasePrim::Text {
        x: item_rect.x + inset,
        y: item_rect.y,
        layout,
        clip: Some(item_rect),
    });
    hits.push(DatabaseAuthoringHit {
        rect: item_rect,
        kind,
        scrolls_x: false,
    });
}

pub(in crate::database) fn render_row_menu_at(
    ctx: &DbRenderCtx<'_>,
    menu: &RowMenuState,
    menu_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    use DatabaseAuthoringHitKind as Hit;
    use ui_tokens::icons;

    let is_kanban = menu.origin_bucket_key.is_some();
    let row_id = || menu.row_id.clone();
    let expand = if is_kanban {
        Key::EditorDatabaseRowMenuExpandCard
    } else {
        Key::EditorDatabaseRowMenuExpandRow
    };
    let delete = if is_kanban {
        Key::EditorDatabaseRowMenuDeleteCard
    } else {
        Key::EditorDatabaseRowMenuDeleteRow
    };
    let before = (
        Key::EditorDatabaseRowMenuInsertBefore,
        &icons::INSERT_ABOVE,
        Hit::RowMenuInsertAbove { row_id: row_id() },
    );
    let after = (
        Key::EditorDatabaseRowMenuInsertAfter,
        &icons::INSERT_BELOW,
        Hit::RowMenuInsertBelow { row_id: row_id() },
    );
    let expand = (
        expand,
        &icons::EXPAND_FULL,
        Hit::OpenRowPeek { row_id: row_id() },
    );
    let delete = (
        delete,
        &icons::DELETE,
        Hit::RowMenuDelete { row_id: row_id() },
    );
    let items = if is_kanban {
        [
            expand,
            (
                Key::EditorDatabaseRowMenuMoveTo,
                &icons::ARROW_RIGHT_BIG,
                Hit::RowMenuOpenMoveTo,
            ),
            before,
            after,
            delete,
        ]
    } else {
        [
            expand,
            before,
            after,
            (
                Key::EditorCommonDuplicate,
                &icons::DUPLICATE,
                Hit::RowMenuDuplicate { row_id: row_id() },
            ),
            delete,
        ]
    };
    let touch = ctx.form_factor.is_touch_form_factor();
    let mut y = menu_rect.y + ROW_MENU_PAD;
    for (idx, (label, icon, kind)) in items.into_iter().enumerate() {
        if touch && !is_kanban && (1..4).contains(&idx) {
            continue;
        }
        if !touch && (idx == 4 || (is_kanban && idx == 2)) {
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(menu_rect.x + 6.0, y + 2.0, menu_rect.w - 12.0, 1.0),
                ctx.palette.border,
            ));
            y += 5.0;
        }
        if matches!(kind, Hit::RowMenuOpenMoveTo) {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(menu_rect.right() - 22.0, y + 8.0, 14.0, 14.0),
                icon: IconPaint::from_def(&icons::ARROW_RIGHT_SMALL),
                color: ctx.palette.icon,
            });
        }
        push_menu_item(
            ctx,
            menu_rect,
            y,
            label.t(ctx.locale),
            Some(IconPaint::from_def(icon)),
            kind,
            idx == 4,
            prims,
            hits,
        );
        y += ROW_MENU_ITEM_H;
    }
}

pub(in crate::database) fn measure_lane_menu_size(menu: &LaneMenuState, touch: bool) -> (f32, f32) {
    let rows =
        1.0 + f32::from(u8::from(menu.bucket_key != UNGROUPS_KEY)) + f32::from(u8::from(touch));
    (ROW_MENU_W, ROW_MENU_PAD * 2.0 + rows * ROW_MENU_ITEM_H)
}

pub(in crate::database) fn render_lane_menu_at(
    ctx: &DbRenderCtx<'_>,
    menu: &LaneMenuState,
    menu_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let mut y = menu_rect.y + ROW_MENU_PAD;
    if ctx.form_factor.is_touch_form_factor() {
        push_menu_item(
            ctx,
            menu_rect,
            y,
            Key::EditorDatabaseLaneMenuInsertCard.t(ctx.locale),
            Some(IconPaint::from_def(&ui_tokens::icons::PLUS)),
            DatabaseAuthoringHitKind::KanbanLaneMenuAddCard {
                column_id: menu.column_id.clone(),
                bucket_key: menu.bucket_key.clone(),
            },
            false,
            prims,
            hits,
        );
        y += ROW_MENU_ITEM_H;
    }
    let Some(group) = resolve_effective_group_by(ctx.view, ctx.data) else {
        return;
    };
    let buckets = group_view_rows_with_titles(
        ctx.rows,
        ctx.view,
        &group,
        ctx.data,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
    );
    let rows: Vec<String> = buckets
        .into_iter()
        .find(|b| b.key == menu.bucket_key)
        .into_iter()
        .flat_map(|b| b.rows)
        .map(|r| r.row_id)
        .collect();
    for (label, delete) in [
        (Key::EditorDatabaseRowMenuUngroup, false),
        (Key::EditorDatabaseLaneMenuDeleteCards, true),
    ] {
        if !delete && menu.bucket_key == UNGROUPS_KEY {
            continue;
        }
        push_menu_item(
            ctx,
            menu_rect,
            y,
            label.t(ctx.locale),
            Some(IconPaint::from_def(if delete {
                &ui_tokens::icons::DELETE
            } else {
                &ui_tokens::icons::GROUPING
            })),
            DatabaseAuthoringHitKind::KanbanLaneCards {
                column_id: menu.column_id.clone(),
                bucket_key: menu.bucket_key.clone(),
                rows: rows.clone(),
                delete,
            },
            delete,
            prims,
            hits,
        );
        y += ROW_MENU_ITEM_H;
    }
}

/// Record `popover_anchor` when `row_menu` is open for `row_id`.
pub(in crate::database) fn maybe_set_row_menu_anchor(
    ctx: &DbRenderCtx<'_>,
    row_id: &str,
    is_kanban: bool,
    host_rect: FlowRect,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
) {
    if !ctx.mobile_readonly
        && ctx
            .ui_state
            .authoring
            .row_menu
            .as_ref()
            .is_some_and(|m| m.origin_bucket_key.is_some() == is_kanban && m.row_id == row_id)
    {
        *popover_anchor = Some(DatabasePopoverAnchor {
            rect: FlowRect::new(
                (host_rect.right() - 28.0).max(host_rect.x),
                host_rect.y + if is_kanban { 4.0 } else { 0.0 },
                24.0,
                if is_kanban { 24.0 } else { host_rect.h },
            ),
            scrolls_x: true,
        });
    }
}

/// Append the desktop `+` add-view trigger right after the view tab strip.
pub(in crate::database) fn push_add_view_button(
    axis: InlineAxis,
    cursor: f32,
    y: f32,
    tab_h: f32,
    tabs_right: f32,
    icon_color: ui::Hsla,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if cursor + 26.0 > tabs_right {
        return;
    }
    let rect = axis.map_rect(FlowRect::new(cursor, y, 26.0, tab_h));
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(rect.x + 6.0, rect.y + (tab_h - 14.0) * 0.5, 14.0, 14.0),
        icon: IconPaint::from_def(&ui_tokens::icons::PLUS),
        color: icon_color,
    });
    authoring_hits.push(DatabaseAuthoringHit {
        rect,
        kind: DatabaseAuthoringHitKind::AddView,
        scrolls_x: false,
    });
}
