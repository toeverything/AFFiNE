//! BlockSuite `0.27.5`-aligned `New filter` column picker and nested `Filter group` editor.

use blocksuite_playground_doc::read::{DatabaseData, DatabaseView};
use serde_json::Value as JsonValue;
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim, DatabaseViewAction, DbRenderCtx,
    ROW_MENU_ITEM_H, column_icon_name,
    json_ops::{filter_conditions, parse_filter_chips},
    panel_chrome, push_menu_item, resolve_view_variables,
};

const NEW_FILTER_W: f32 = 224.0;
const GROUP_PANEL_W: f32 = 276.0;
const PANEL_PAD: f32 = 8.0;
const HEADER_H: f32 = 24.0;
const CHILD_ROW_H: f32 = 26.0;

pub(super) fn new_filter_content_height(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    data: &DatabaseData,
    target_group: Option<usize>,
) -> f32 {
    let vars = resolve_view_variables(data, view, ctx.locale);
    let group_extra = if target_group.is_none() {
        9.0 + ROW_MENU_ITEM_H
    } else {
        0.0
    };
    38.0 + vars.len() as f32 * ROW_MENU_ITEM_H + group_extra
}

pub(super) fn measure_new_filter_panel_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    data: &DatabaseData,
    target_group: Option<usize>,
) -> (f32, f32) {
    (
        NEW_FILTER_W,
        new_filter_content_height(ctx, view, data, target_group).min(360.0),
    )
}

pub(super) fn render_new_filter_panel_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel_rect: FlowRect,
    target_group: Option<usize>,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let auth = &ctx.ui_state.authoring;
    let back_hit = if target_group.is_some() {
        Some(DatabaseAuthoringHitKind::FilterPanelBack)
    } else {
        auth.toolbar_from_settings
            .then_some(DatabaseAuthoringHitKind::View(
                DatabaseViewAction::ToggleViewOptions,
            ))
    };
    let start_y = panel_chrome::render_panel_header(
        ctx,
        panel_rect,
        Key::EditorDatabaseFilterNewFilter.t(ctx.locale),
        back_hit,
        true,
        prims,
        hits,
    ) + 4.0;

    let vars = resolve_view_variables(ctx.data, view, ctx.locale);
    let footer_h = if target_group.is_none() {
        9.0 + ROW_MENU_ITEM_H
    } else {
        0.0
    };
    let list_bottom = panel_rect.bottom() - 6.0 - footer_h;
    let visible_h = (list_bottom - start_y).max(1.0);
    let max_scroll = (vars.len() as f32 * ROW_MENU_ITEM_H - visible_h).max(0.0);
    let scroll = ctx
        .ui_state
        .authoring
        .toolbar_scroll_y
        .clamp(0.0, max_scroll);
    let mut rendered_bottom = start_y;
    for (idx, var) in vars.iter().enumerate() {
        let row_y = start_y + idx as f32 * ROW_MENU_ITEM_H - scroll;
        if row_y < start_y - 0.5 || row_y + ROW_MENU_ITEM_H > list_bottom + 0.5 {
            continue;
        }
        push_menu_item(
            ctx,
            panel_rect,
            row_y,
            &var.name,
            Some(IconPaint::named(column_icon_name(&var.col_type))),
            DatabaseAuthoringHitKind::FilterPickColumn {
                column_id: var.id.clone(),
            },
            false,
            prims,
            hits,
        );
        rendered_bottom = row_y + ROW_MENU_ITEM_H;
    }

    if target_group.is_none() {
        let foot_y = if max_scroll > 0.0 {
            list_bottom
        } else {
            rendered_bottom
        };
        prims.push(DbRenderCtx::hairline(
            FlowRect::new(
                panel_rect.x + PANEL_PAD,
                foot_y + 4.0,
                panel_rect.w - PANEL_PAD * 2.0,
                1.0,
            ),
            ctx.inside_border(),
        ));
        push_menu_item(
            ctx,
            panel_rect,
            foot_y + 9.0,
            Key::EditorDatabaseFilterAddFilterGroup.t(ctx.locale),
            Some(IconPaint::from_def(&icons::PLUS)),
            DatabaseAuthoringHitKind::FilterPickGroup,
            false,
            prims,
            hits,
        );
    }
}

fn valid_group_at(view: &DatabaseView, index: usize) -> Option<&JsonValue> {
    filter_conditions(view.filter.as_ref())
        .into_iter()
        .nth(index)
        .filter(|g| g.get("type").and_then(JsonValue::as_str) == Some("group"))
}

pub(super) fn measure_group_editor_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    index: usize,
) -> (f32, f32) {
    let Some(group) = valid_group_at(view, index) else {
        return measure_new_filter_panel_size(ctx, view, ctx.data, None);
    };
    let children_count = filter_conditions(Some(group)).len();
    let rows_h = children_count.max(1) as f32 * CHILD_ROW_H;
    let h = PANEL_PAD * 2.0 + HEADER_H + 4.0 + 32.0 + rows_h + 9.0 + ROW_MENU_ITEM_H * 2.0;
    (GROUP_PANEL_W, h)
}

pub(super) fn render_group_editor_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel_rect: FlowRect,
    index: usize,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let Some(group_val) = valid_group_at(view, index) else {
        render_new_filter_panel_at(ctx, view, panel_rect, None, prims, hits);
        return;
    };
    let mut y = panel_chrome::render_panel_header(
        ctx,
        panel_rect,
        Key::EditorDatabaseFilterGroupTitle.t(ctx.locale),
        Some(DatabaseAuthoringHitKind::FilterPanelBack),
        true,
        prims,
        hits,
    ) + 4.0;

    let op = group_val
        .get("op")
        .and_then(JsonValue::as_str)
        .unwrap_or("and");
    let op_label = if op == "or" {
        Key::EditorDatabaseFilterGroupOr.t(ctx.locale)
    } else {
        Key::EditorDatabaseFilterGroupAnd.t(ctx.locale)
    };
    let op_rect = FlowRect::new(panel_rect.x + PANEL_PAD, y + 2.0, 96.0, 26.0);
    panel_chrome::render_dropdown_button(
        ctx,
        op_rect,
        None,
        op_label,
        false,
        DatabaseAuthoringHitKind::FilterGroupToggleOp { index },
        prims,
        hits,
    );
    y += 32.0;

    let child_chips = parse_filter_chips(
        Some(group_val),
        &ctx.data.columns,
        ctx.offset_at_ms,
        ctx.locale,
    );
    let inner_x = panel_rect.x + PANEL_PAD;
    let row_w = (panel_rect.w - PANEL_PAD * 2.0).max(1.0);
    if child_chips.is_empty() {
        prims.push(ctx.single_line_clipped(
            Key::EditorCommonFilter.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                ctx.palette.text_secondary,
            ),
            inner_x,
            y,
            row_w,
            CHILD_ROW_H,
            InlineAlign::Left,
        ));
        y += CHILD_ROW_H;
    } else {
        for chip in child_chips {
            let row_rect = FlowRect::new(inner_x, y + 1.0, row_w, CHILD_ROW_H - 2.0);
            prims.push(DatabasePrim::Quad {
                rect: row_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
            prims.push(ctx.single_line_clipped(
                &chip.label,
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    ctx.palette.text_primary,
                ),
                row_rect.x + 8.0,
                row_rect.y,
                (row_rect.w - 30.0).max(1.0),
                row_rect.h,
                InlineAlign::Left,
            ));
            let del_rect = FlowRect::new(row_rect.right() - 22.0, row_rect.y + 2.0, 20.0, 20.0);
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(del_rect.x + 4.0, del_rect.y + 4.0, 12.0, 12.0),
                icon: IconPaint::from_def(&icons::CLOSE),
                color: ctx.palette.text_secondary,
            });
            hits.push(DatabaseAuthoringHit {
                rect: del_rect,
                kind: DatabaseAuthoringHitKind::FilterGroupRemoveChild {
                    index,
                    child_index: chip.condition_index,
                },
                scrolls_x: false,
            });
            y += CHILD_ROW_H;
        }
    }

    prims.push(DbRenderCtx::hairline(
        FlowRect::new(inner_x, y + 4.0, row_w, 1.0),
        ctx.inside_border(),
    ));
    y += 9.0;

    push_menu_item(
        ctx,
        panel_rect,
        y,
        Key::EditorDatabaseFilterAddFilter.t(ctx.locale),
        Some(IconPaint::from_def(&icons::PLUS)),
        DatabaseAuthoringHitKind::FilterGroupStartAddRule { index },
        false,
        prims,
        hits,
    );
    y += ROW_MENU_ITEM_H;

    push_menu_item(
        ctx,
        panel_rect,
        y,
        Key::EditorCommonDelete.t(ctx.locale),
        Some(IconPaint::from_def(&icons::DELETE)),
        DatabaseAuthoringHitKind::FilterGroupDelete { index },
        true,
        prims,
        hits,
    );
}
