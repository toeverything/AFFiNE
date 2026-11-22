//! BlockSuite `0.27.5`-aligned database `New sort` and `Sort` root detail panels.

use blocksuite_playground_doc::read::{DatabaseData, DatabaseView};
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::{Key, Locale},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim, DatabaseViewAction, DbRenderCtx,
    ROW_MENU_ITEM_H, SortPanelStep, ViewVariable, column_icon_name, panel_chrome,
    panels::column_name_for, parse_sort_rules, push_menu_item, resolve_view_variables,
};

const SORT_ROOT_W: f32 = 332.0;
const NEW_SORT_W: f32 = 220.0;
const ORDER_MENU_W: f32 = 168.0;
const PANEL_PAD: f32 = 8.0;
const HEADER_H: f32 = 24.0;
const RULE_ROW_H: f32 = 32.0;

fn remaining_sort_vars(
    data: &DatabaseData,
    view: &DatabaseView,
    locale: Locale,
) -> (Vec<ViewVariable>, Vec<ViewVariable>) {
    let vars = resolve_view_variables(data, view, locale);
    let rules = parse_sort_rules(view.sort.as_ref());
    let remaining = vars
        .iter()
        .filter(|var| !rules.iter().any(|rule| rule.column_id == var.id))
        .cloned()
        .collect();
    (vars, remaining)
}

fn is_standalone_new_sort(ctx: &DbRenderCtx<'_>, view: &DatabaseView) -> bool {
    parse_sort_rules(view.sort.as_ref()).is_empty()
        && ctx.ui_state.authoring.sort_step == SortPanelStep::AddSort
        && !ctx.ui_state.authoring.toolbar_from_settings
}

pub(super) const SORT_PANEL_MAX_H: f32 = 360.0;

fn sort_root_footer_metrics(rules_len: usize, has_remaining: bool) -> (f32, f32, f32) {
    let divider_h = if rules_len == 0 { 4.0 } else { 9.0 };
    let add_h = if has_remaining { ROW_MENU_ITEM_H } else { 0.0 };
    let del_h = ROW_MENU_ITEM_H;
    (divider_h, add_h, divider_h + add_h + del_h)
}

pub(super) fn sort_root_content_height(
    data: &DatabaseData,
    view: &DatabaseView,
    locale: Locale,
) -> f32 {
    let rules = parse_sort_rules(view.sort.as_ref());
    let (_, remaining) = remaining_sort_vars(data, view, locale);
    let rules_h = rules.len() as f32 * RULE_ROW_H;
    let (_, _, footer_h) = sort_root_footer_metrics(rules.len(), !remaining.is_empty());
    16.0 + HEADER_H + rules_h + footer_h
}

pub(super) fn sort_submenu_content_height(
    ctx_step: SortPanelStep,
    view: &DatabaseView,
    data: &DatabaseData,
    locale: Locale,
) -> Option<(f32, f32)> {
    let rules = parse_sort_rules(view.sort.as_ref());
    match ctx_step {
        SortPanelStep::Root => None,
        SortPanelStep::AddSort => {
            let (_, remaining) = remaining_sort_vars(data, view, locale);
            if remaining.is_empty() {
                return None;
            }
            Some((
                NEW_SORT_W,
                PANEL_PAD * 2.0 + HEADER_H + 4.0 + remaining.len() as f32 * ROW_MENU_ITEM_H,
            ))
        }
        SortPanelStep::EditColumn { index } => {
            if index >= rules.len() {
                return None;
            }
            let current_col = &rules[index].column_id;
            let vars = resolve_view_variables(data, view, locale);
            let count = vars
                .iter()
                .filter(|v| {
                    v.id == *current_col
                        || !rules
                            .iter()
                            .enumerate()
                            .any(|(i, r)| i != index && r.column_id == v.id)
                })
                .count();
            Some((NEW_SORT_W, 8.0 + count.max(1) as f32 * ROW_MENU_ITEM_H))
        }
        SortPanelStep::EditOrder { index } => {
            if index >= rules.len() {
                return None;
            }
            Some((ORDER_MENU_W, 8.0 + 2.0 * ROW_MENU_ITEM_H))
        }
    }
}

pub(super) fn measure_sort_panel_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    data: &DatabaseData,
) -> (f32, f32) {
    if is_standalone_new_sort(ctx, view) {
        let (_, remaining) = remaining_sort_vars(data, view, ctx.locale);
        let h = (38.0 + remaining.len().max(1) as f32 * ROW_MENU_ITEM_H).min(SORT_PANEL_MAX_H);
        return (NEW_SORT_W, h);
    }
    (
        SORT_ROOT_W,
        sort_root_content_height(data, view, ctx.locale).min(SORT_PANEL_MAX_H),
    )
}

pub(super) fn render_sort_panel_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if is_standalone_new_sort(ctx, view) {
        let (_, remaining) = remaining_sort_vars(ctx.data, view, ctx.locale);
        let y = panel_chrome::render_panel_header(
            ctx,
            panel_rect,
            Key::EditorDatabaseSortNewSort.t(ctx.locale),
            None,
            true,
            prims,
            hits,
        );
        render_add_sort_rows(ctx, panel_rect, y + 4.0, &remaining, prims, hits);
        return;
    }

    let auth = &ctx.ui_state.authoring;
    let back_hit = auth
        .toolbar_from_settings
        .then_some(DatabaseAuthoringHitKind::View(
            DatabaseViewAction::ToggleViewOptions,
        ));
    let rules_start_y = panel_chrome::render_panel_header(
        ctx,
        panel_rect,
        Key::EditorCommonSort.t(ctx.locale),
        back_hit,
        true,
        prims,
        hits,
    ) + 4.0;

    let vars = resolve_view_variables(ctx.data, view, ctx.locale);
    let rules = parse_sort_rules(view.sort.as_ref());
    let (_, remaining) = remaining_sort_vars(ctx.data, view, ctx.locale);
    let rtl = ctx.direction.is_rtl();
    let inner_x = panel_rect.x + PANEL_PAD;
    let col_w = 138.0;
    let order_w = 114.0;
    let del_sz = 24.0;
    let gap = 6.0;
    let (_, _, footer_h) = sort_root_footer_metrics(rules.len(), !remaining.is_empty());
    let footer_top = (panel_rect.bottom() - 4.0 - footer_h).max(rules_start_y);
    let visible_h = (footer_top - rules_start_y).max(0.0);
    let max_scroll = (rules.len() as f32 * RULE_ROW_H - visible_h).max(0.0);
    let scroll = if auth.sort_step == SortPanelStep::Root {
        auth.toolbar_scroll_y.clamp(0.0, max_scroll)
    } else {
        0.0
    };

    for (idx, rule) in rules.iter().enumerate() {
        let y = rules_start_y + idx as f32 * RULE_ROW_H - scroll;
        if y < rules_start_y - 0.5 || y + RULE_ROW_H > footer_top + 0.5 {
            continue;
        }
        let col_rect = if rtl {
            FlowRect::new(panel_rect.right() - PANEL_PAD - col_w, y + 3.0, col_w, 26.0)
        } else {
            FlowRect::new(inner_x, y + 3.0, col_w, 26.0)
        };
        let order_rect = if rtl {
            FlowRect::new(col_rect.x - gap - order_w, y + 3.0, order_w, 26.0)
        } else {
            FlowRect::new(col_rect.right() + gap, y + 3.0, order_w, 26.0)
        };
        let del_rect = if rtl {
            FlowRect::new(inner_x, y + 4.0, del_sz, del_sz)
        } else {
            FlowRect::new(
                panel_rect.right() - PANEL_PAD - del_sz,
                y + 4.0,
                del_sz,
                del_sz,
            )
        };

        let meta = vars.iter().find(|v| v.id == rule.column_id);
        let col_label = meta.map_or_else(
            || column_name_for(&ctx.data.columns, &rule.column_id, ctx.locale).to_string(),
            |v| v.name.clone(),
        );
        let col_type = meta.map_or("title", |v| v.col_type.as_str());
        panel_chrome::render_dropdown_button(
            ctx,
            col_rect,
            Some(IconPaint::named(column_icon_name(col_type))),
            &col_label,
            auth.sort_step == SortPanelStep::EditColumn { index: idx },
            DatabaseAuthoringHitKind::ToolbarSortOpenColumnMenu { index: idx },
            prims,
            hits,
        );

        let order_label = if rule.desc {
            Key::EditorDatabaseSortDescending.t(ctx.locale)
        } else {
            Key::EditorDatabaseSortAscending.t(ctx.locale)
        };
        panel_chrome::render_dropdown_button(
            ctx,
            order_rect,
            None,
            order_label,
            auth.sort_step == SortPanelStep::EditOrder { index: idx },
            DatabaseAuthoringHitKind::ToolbarSortOpenOrderMenu { index: idx },
            prims,
            hits,
        );

        let hovered = panel_chrome::is_hovered(ctx, del_rect);
        if hovered {
            prims.push(DatabasePrim::Quad {
                rect: del_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(del_rect.x + 5.0, del_rect.y + 5.0, 14.0, 14.0),
            icon: IconPaint::from_def(&icons::CLOSE),
            color: if hovered {
                ctx.palette.text_primary
            } else {
                ctx.palette.text_secondary
            },
        });
        hits.push(DatabaseAuthoringHit {
            rect: del_rect,
            kind: DatabaseAuthoringHitKind::ToolbarRemoveSort { index: idx },
            scrolls_x: false,
        });
    }

    let mut y = footer_top;
    if !rules.is_empty() {
        prims.push(DbRenderCtx::hairline(
            FlowRect::new(inner_x, y + 4.0, panel_rect.w - PANEL_PAD * 2.0, 1.0),
            ctx.inside_border(),
        ));
        y += 9.0;
    } else {
        y += 4.0;
    }

    if !remaining.is_empty() {
        push_menu_item(
            ctx,
            panel_rect,
            y,
            Key::EditorDatabaseSortAddSort.t(ctx.locale),
            Some(IconPaint::from_def(&icons::PLUS)),
            DatabaseAuthoringHitKind::ToolbarSortStartAdd,
            false,
            prims,
            hits,
        );
        y += ROW_MENU_ITEM_H;
    }

    push_menu_item(
        ctx,
        panel_rect,
        y,
        Key::EditorCommonDelete.t(ctx.locale),
        Some(IconPaint::from_def(&icons::DELETE)),
        DatabaseAuthoringHitKind::ToolbarClearAllSorts,
        true,
        prims,
        hits,
    );
}

pub(super) fn measure_sort_submenu_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    data: &DatabaseData,
) -> Option<(f32, f32)> {
    if is_standalone_new_sort(ctx, view) {
        return None;
    }
    let (w, h) =
        sort_submenu_content_height(ctx.ui_state.authoring.sort_step, view, data, ctx.locale)?;
    Some((w, h.min(SORT_PANEL_MAX_H)))
}

pub(super) fn render_sort_submenu_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let rules = parse_sort_rules(view.sort.as_ref());
    match ctx.ui_state.authoring.sort_step {
        SortPanelStep::Root => {}
        SortPanelStep::AddSort => {
            let (_, remaining) = remaining_sort_vars(ctx.data, view, ctx.locale);
            let y = panel_chrome::render_panel_header(
                ctx,
                rect,
                Key::EditorDatabaseSortNewSort.t(ctx.locale),
                None,
                false,
                prims,
                hits,
            );
            render_add_sort_rows(ctx, rect, y + 4.0, &remaining, prims, hits);
        }
        SortPanelStep::EditColumn { index } => {
            let Some(current) = rules.get(index) else {
                return;
            };
            let vars: Vec<ViewVariable> = resolve_view_variables(ctx.data, view, ctx.locale)
                .into_iter()
                .filter(|var| {
                    var.id == current.column_id
                        || !rules
                            .iter()
                            .enumerate()
                            .any(|(i, r)| i != index && r.column_id == var.id)
                })
                .collect();
            let start_y = rect.y + 4.0;
            let bottom = rect.bottom() - 4.0;
            let visible_h = (bottom - start_y).max(1.0);
            let max_scroll = (vars.len() as f32 * ROW_MENU_ITEM_H - visible_h).max(0.0);
            let scroll = ctx
                .ui_state
                .authoring
                .toolbar_scroll_y
                .clamp(0.0, max_scroll);
            for (idx, var) in vars.into_iter().enumerate() {
                let y = start_y + idx as f32 * ROW_MENU_ITEM_H - scroll;
                if y < start_y - 0.5 || y + ROW_MENU_ITEM_H > bottom + 0.5 {
                    continue;
                }
                panel_chrome::render_selectable_row(
                    ctx,
                    rect,
                    y,
                    Some(IconPaint::named(column_icon_name(&var.col_type))),
                    &var.name,
                    var.id == current.column_id,
                    DatabaseAuthoringHitKind::ToolbarSortSetColumn {
                        index,
                        column_id: var.id,
                    },
                    prims,
                    hits,
                );
            }
        }
        SortPanelStep::EditOrder { index } => {
            let Some(current) = rules.get(index) else {
                return;
            };
            let mut y = rect.y + 4.0;
            for (label, desc) in [
                (Key::EditorDatabaseSortAscending.t(ctx.locale), false),
                (Key::EditorDatabaseSortDescending.t(ctx.locale), true),
            ] {
                panel_chrome::render_selectable_row(
                    ctx,
                    rect,
                    y,
                    None,
                    label,
                    current.desc == desc,
                    DatabaseAuthoringHitKind::ToolbarSortSetOrder {
                        index,
                        descending: desc,
                    },
                    prims,
                    hits,
                );
                y += ROW_MENU_ITEM_H;
            }
        }
    }
}

pub(super) fn new_sort_content_height(
    data: &DatabaseData,
    view: &DatabaseView,
    locale: Locale,
) -> f32 {
    let (_, remaining) = remaining_sort_vars(data, view, locale);
    38.0 + remaining.len().max(1) as f32 * ROW_MENU_ITEM_H
}

fn render_add_sort_rows(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    start_y: f32,
    vars: &[ViewVariable],
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if vars.is_empty() {
        prims.push(ctx.single_line_clipped(
            Key::EditorCommonSort.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                ctx.palette.text_secondary,
            ),
            rect.x + PANEL_PAD,
            start_y,
            (rect.w - PANEL_PAD * 2.0).max(1.0),
            ROW_MENU_ITEM_H,
            InlineAlign::Left,
        ));
        return;
    }
    let bottom = rect.bottom() - 6.0;
    let visible_h = (bottom - start_y).max(1.0);
    let max_scroll = (vars.len() as f32 * ROW_MENU_ITEM_H - visible_h).max(0.0);
    let scroll = ctx
        .ui_state
        .authoring
        .toolbar_scroll_y
        .clamp(0.0, max_scroll);
    for (idx, var) in vars.iter().enumerate() {
        let y = start_y + idx as f32 * ROW_MENU_ITEM_H - scroll;
        if y < start_y - 0.5 || y + ROW_MENU_ITEM_H > bottom + 0.5 {
            continue;
        }
        push_menu_item(
            ctx,
            rect,
            y,
            &var.name,
            Some(IconPaint::named(column_icon_name(&var.col_type))),
            DatabaseAuthoringHitKind::ToolbarAddOrFlipSort {
                column_id: var.id.clone(),
            },
            false,
            prims,
            hits,
        );
    }
}
