//! Row / card and Kanban lane context menu popovers, their popover anchors, and the desktop
//! `+` add-view trigger.

use crate::{
    block_flow::{FlowRect, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconDef, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePopoverAnchor, DatabasePrim,
    DbRenderCtx, InlineAxis, LaneMenuState, RowMenuAnchor, RowMenuState, UNGROUPS_KEY,
    group_view_rows_with_titles, resolve_effective_group_by,
};

pub(in crate::database) const ROW_MENU_W: f32 = 176.0;
pub(in crate::database) const ROW_MENU_ITEM_H: f32 = 30.0;
pub(in crate::database) const ROW_MENU_PAD: f32 = 4.0;
pub(in crate::database) const NARROW_TITLE_ROW_OPS_THRESHOLD: f32 = 60.0;

fn touch_row_ops_suppressed(ctx: &DbRenderCtx<'_>, row_id: &str) -> bool {
    !ctx.form_factor.is_touch_form_factor()
        || ctx.mobile_readonly
        || ctx
            .ui_state
            .authoring
            .active_cell
            .as_ref()
            .is_some_and(|cell| cell.row_id == row_id)
}

fn push_touch_row_button(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    icon: &'static IconDef,
    kind: DatabaseAuthoringHitKind,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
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

/// Paint the touch `More` row action inside the dedicated trailing row-action slot for narrow
/// Table title columns (`< NARROW_TITLE_ROW_OPS_THRESHOLD`), outside all data cells.
#[allow(clippy::too_many_arguments)]
pub(in crate::database) fn push_trailing_touch_row_menu(
    ctx: &DbRenderCtx<'_>,
    row_id: &str,
    slot_rect: FlowRect,
    top: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
) {
    if touch_row_ops_suppressed(ctx, row_id) {
        return;
    }
    let menu = FlowRect::new(slot_rect.x + (slot_rect.w - 24.0) * 0.5, top, 24.0, 24.0);
    if ctx
        .ui_state
        .authoring
        .row_menu
        .as_ref()
        .is_some_and(|m| m.row_id == row_id && m.origin_bucket_key.is_none())
    {
        *popover_anchor = Some(DatabasePopoverAnchor {
            rect: menu,
            scrolls_x: true,
        });
    }
    push_touch_row_button(
        ctx,
        menu,
        &ui_tokens::icons::MORE_HORIZONTAL,
        DatabaseAuthoringHitKind::OpenRowMenu {
            row_id: row_id.to_string(),
            origin_bucket_key: None,
        },
        prims,
        hits,
    );
}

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
    if touch_row_ops_suppressed(ctx, row_id) {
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
        if bucket_key.is_none()
            && host_rect.w
                <= f32::from(blocksuite_playground_doc::schema::DEFAULT_DATABASE_COLUMN_MIN_WIDTH)
            && rect == peek
        {
            continue;
        }
        push_touch_row_button(ctx, rect, icon, kind, prims, hits);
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

/// One row of the row or card menu: label, icon, action, and whether it is destructive.
type RowMenuItem = (Key, &'static IconDef, DatabaseAuthoringHitKind, bool);

/// The groups of the row or card menu, in order. A divider splits two groups on desktop
/// (`0.27.5` `table/pc/menu.ts` `popRowMenu` and `kanban/pc/menu.ts` `popCardMenu`). Touch hosts
/// show the Table row menu without its insert group.
pub(in crate::database) fn row_menu_groups(
    menu: &RowMenuState,
    touch: bool,
) -> Vec<Vec<RowMenuItem>> {
    use DatabaseAuthoringHitKind as Hit;
    use ui_tokens::icons;

    if menu.multi_row {
        return vec![
            vec![(
                Key::EditorCommonCopy,
                &icons::COPY,
                Hit::RowMenuCopyRows,
                false,
            )],
            vec![(
                Key::EditorDatabaseRowMenuDeleteRows,
                &icons::DELETE,
                Hit::RowMenuDeleteRows,
                true,
            )],
        ];
    }
    let is_kanban = menu.origin_bucket_key.is_some();
    let row_id = || menu.row_id.clone();
    let (expand, delete) = if is_kanban {
        (
            Key::EditorDatabaseRowMenuExpandCard,
            Key::EditorDatabaseRowMenuDeleteCard,
        )
    } else {
        (
            Key::EditorDatabaseRowMenuExpandRow,
            Key::EditorDatabaseRowMenuDeleteRow,
        )
    };
    let mut head = vec![(
        expand,
        &icons::EXPAND_FULL,
        Hit::OpenRowPeek { row_id: row_id() },
        false,
    )];
    if is_kanban {
        head.push((
            Key::EditorDatabaseRowMenuMoveTo,
            &icons::ARROW_RIGHT_BIG,
            Hit::RowMenuOpenMoveTo,
            false,
        ));
    }
    let insert = vec![
        (
            Key::EditorDatabaseRowMenuInsertBefore,
            &icons::INSERT_ABOVE,
            Hit::RowMenuInsertAbove { row_id: row_id() },
            false,
        ),
        (
            Key::EditorDatabaseRowMenuInsertAfter,
            &icons::INSERT_BELOW,
            Hit::RowMenuInsertBelow { row_id: row_id() },
            false,
        ),
    ];
    let delete = vec![(
        delete,
        &icons::DELETE,
        Hit::RowMenuDelete { row_id: row_id() },
        true,
    )];
    if touch && !is_kanban {
        vec![head, delete]
    } else {
        vec![head, insert, delete]
    }
}

/// Size of the row or card menu with the groups of [`row_menu_groups`].
pub(in crate::database) fn measure_row_menu_size(menu: &RowMenuState, touch: bool) -> (f32, f32) {
    let groups = row_menu_groups(menu, touch);
    let rows: usize = groups.iter().map(Vec::len).sum();
    let dividers = if touch { 0 } else { groups.len() - 1 };
    (
        ROW_MENU_W,
        ROW_MENU_PAD * 2.0 + rows as f32 * ROW_MENU_ITEM_H + dividers as f32 * 5.0,
    )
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
    let touch = ctx.form_factor.is_touch_form_factor();
    let mut y = menu_rect.y + ROW_MENU_PAD;
    for (idx, group) in row_menu_groups(menu, touch).into_iter().enumerate() {
        if !touch && idx > 0 {
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(menu_rect.x + 6.0, y + 2.0, menu_rect.w - 12.0, 1.0),
                ctx.palette.border,
            ));
            y += 5.0;
        }
        for (label, icon, kind, destructive) in group {
            if matches!(kind, DatabaseAuthoringHitKind::RowMenuOpenMoveTo) {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(menu_rect.right() - 22.0, y + 8.0, 14.0, 14.0),
                    icon: IconPaint::from_def(&ui_tokens::icons::ARROW_RIGHT_SMALL),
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
                destructive,
                prims,
                hits,
            );
            y += ROW_MENU_ITEM_H;
        }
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

/// Anchor of a Kanban card menu that opens at a cell or at the card ([`RowMenuAnchor::Cell`] and
/// [`RowMenuAnchor::Card`]): the rect of that cell or card among the laid-out `hits`. A cell
/// that the card does not show falls back to the card. The Table row places its cell anchor
/// while it lays the row out.
pub(in crate::database) fn row_menu_hit_anchor(
    menu: &RowMenuState,
    hits: &[DatabaseAuthoringHit],
) -> Option<DatabasePopoverAnchor> {
    use DatabaseAuthoringHitKind as Hit;
    let bucket = menu.origin_bucket_key.as_deref()?;
    let card = hits.iter().find(|h| {
        matches!(&h.kind, Hit::KanbanCardDragRegion { row_id, origin_bucket_key, .. }
            if *row_id == menu.row_id && origin_bucket_key == bucket)
    });
    let hit = match &menu.anchor {
        RowMenuAnchor::More => return None,
        RowMenuAnchor::Card => card?,
        RowMenuAnchor::Cell(column) => hits
            .iter()
            .find(|h| {
                matches!(&h.kind, Hit::EditCell { row_id, column_id, .. }
                    if *row_id == menu.row_id && column_id == column)
                    && card.is_some_and(|c| c.rect.contains(h.rect.x + 1.0, h.rect.y + 1.0))
            })
            .or(card)?,
    };
    Some(DatabasePopoverAnchor {
        rect: hit.rect,
        scrolls_x: hit.scrolls_x,
    })
}

/// Record `popover_anchor` at the `…` button when `row_menu` is open for `row_id`. A menu that
/// opens at a cell takes this anchor only until the row lays that cell out.
pub(in crate::database) fn maybe_set_row_menu_anchor(
    ctx: &DbRenderCtx<'_>,
    row_id: &str,
    is_kanban: bool,
    host_rect: FlowRect,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
) {
    if !ctx.mobile_readonly
        && ctx.ui_state.authoring.row_menu.as_ref().is_some_and(|m| {
            m.origin_bucket_key.is_some() == is_kanban
                && m.row_id == row_id
                && (m.anchor == RowMenuAnchor::More || popover_anchor.is_none())
        })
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
