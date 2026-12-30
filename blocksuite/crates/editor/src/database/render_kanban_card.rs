//! Single-card layout and property-line painter for the `affine:database` Kanban view.

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseColumn, DatabaseRow};
use ui_tokens::icons::IconDef;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseActiveCellLayout, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitKind,
    DatabaseHitTarget, DatabasePopoverAnchor,
    cell_editor::{
        is_editable_column_type, kanban_active_rich_cell_from_laid, kanban_rich_cell_prim,
        layout_rich_cell_sized,
    },
    column_ops::{SelectColumnStyleCache, for_each_select_cell_id},
    format_database_created_time, format_database_date, format_database_progress,
    format_number_cell,
    render::{DatabasePrim, DbRenderCtx},
    render_kanban::kanban_title_column_id,
    resolve_rich_text_display,
    rich_cell_cache::CellSlot,
    row_ops,
};

const CARD_PAD: f32 = 8.0;
const PILL_H: f32 = 20.0;
const PILL_GAP_X: f32 = 4.0;
const PILL_GAP_Y: f32 = 4.0;
const PROP_GAP: f32 = 4.0;
const CELL_LINE_H: f32 = 22.0;
const CELL_PAD: f32 = 5.0;
const CELL_H: f32 = CELL_LINE_H + 2.0 * CELL_PAD;
const PROP_ICON: f32 = 16.0;
const PROP_INSET: f32 = PROP_ICON + 12.0;

pub(super) struct KanbanProp<'a> {
    column: &'a DatabaseColumn,
    value: KanbanValue,
}

enum KanbanValue {
    Text(String),
    Pills {
        pills: Vec<PlacedPill>,
        height: f32,
    },
    Checkbox(bool),
    Progress {
        ratio: f32,
        is_complete: bool,
        label: String,
    },
}

struct PlacedPill {
    x_offset: f32,
    y_offset: f32,
    w: f32,
    bg: ui::Hsla,
    layout: std::rc::Rc<crate::block_flow::InlineLayout>,
}

/// Lay out a row of Select / Multi-select pills horizontally with wrapping (`gap: 4px`).
fn layout_wrapped_pills<'a>(
    ctx: &DbRenderCtx<'a>,
    cache: &mut SelectColumnStyleCache<'a>,
    cell_val: &'a DatabaseCellValue,
    inner_w: f32,
) -> (Vec<PlacedPill>, f32) {
    let mut placed = Vec::new();
    let mut cur_x = 0.0_f32;
    let mut cur_y = 0.0_f32;
    for_each_select_cell_id(cell_val, |opt_id| {
        let (bg, layout, pw) = cache.measure_pill(ctx, opt_id, inner_w);
        if cur_x > 0.0 && cur_x + pw > inner_w + 0.5 {
            cur_x = 0.0;
            cur_y += PILL_H + PILL_GAP_Y;
        }
        placed.push(PlacedPill {
            x_offset: cur_x,
            y_offset: cur_y,
            w: pw,
            bg,
            layout,
        });
        cur_x += pw + PILL_GAP_X;
        true
    });
    let total_h = if placed.is_empty() {
        PILL_H
    } else {
        cur_y + PILL_H
    };
    (placed, total_h)
}

fn collect_kanban_card_props<'a>(
    ctx: &DbRenderCtx<'a>,
    row: &DatabaseRow,
    visible_props: &[&'a DatabaseColumn],
    select_caches: &mut [Option<SelectColumnStyleCache<'a>>],
    inner_w: f32,
    prop_lines: &mut Vec<KanbanProp<'a>>,
) {
    prop_lines.clear();
    for (col, select_cache) in visible_props.iter().copied().zip(select_caches) {
        let val = ctx.data.cell(&row.row_id, &col.id);
        let value = match col.column_type.as_str() {
            "select" | "multi-select" => {
                if let Some((cache, val)) = select_cache.as_mut().zip(val) {
                    let (pills, height) = layout_wrapped_pills(ctx, cache, val, inner_w);
                    KanbanValue::Pills { pills, height }
                } else {
                    KanbanValue::Pills {
                        pills: Vec::new(),
                        height: PILL_H,
                    }
                }
            }
            "checkbox" => {
                KanbanValue::Checkbox(val.and_then(DatabaseCellValue::as_bool).unwrap_or(false))
            }
            "progress" => {
                let (ratio, is_complete, label) = format_database_progress(
                    val.and_then(DatabaseCellValue::as_f64).unwrap_or(0.0),
                );
                KanbanValue::Progress {
                    ratio,
                    is_complete,
                    label,
                }
            }
            "number" => KanbanValue::Text(
                val.and_then(DatabaseCellValue::as_f64)
                    .map(|n| format_number_cell(n, &col.data))
                    .unwrap_or_default(),
            ),
            "date" => KanbanValue::Text(
                val.and_then(DatabaseCellValue::as_i64)
                    .map(|ts| format_database_date(ts, (ctx.offset_at_ms)(ts)))
                    .unwrap_or_default(),
            ),
            "created-time" => KanbanValue::Text(
                row.created_at
                    .or_else(|| val.and_then(DatabaseCellValue::as_i64))
                    .filter(|&ts| ts != 0)
                    .map(|ts| format_database_created_time(ts, (ctx.offset_at_ms)(ts)))
                    .unwrap_or_default(),
            ),
            _ => KanbanValue::Text(match val {
                Some(DatabaseCellValue::RichText(rt)) => {
                    resolve_rich_text_display(rt, ctx.page_titles, ctx.locale)
                }
                Some(val) => val.as_str().unwrap_or_default().to_string(),
                None => String::new(),
            }),
        };
        prop_lines.push(KanbanProp { column: col, value });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_kanban_card<'a>(
    ctx: &DbRenderCtx<'a>,
    row: &DatabaseRow,
    row_icon: &'static IconDef,
    group_col_id: &str,
    bucket_key: &str,
    visible_prop_ids: &[&'a DatabaseColumn],
    select_caches: &mut [Option<SelectColumnStyleCache<'a>>],
    prop_lines: &mut Vec<KanbanProp<'a>>,
    card_x: f32,
    cy: f32,
    card_w: f32,
    align: InlineAlign,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
    active_cell: &mut Option<DatabaseActiveCellLayout>,
    active_claimed: &mut bool,
) -> f32 {
    let inner_x = card_x + CARD_PAD;
    let inner_w = (card_w - 2.0 * CARD_PAD).max(1.0);
    let rtl = ctx.direction.is_rtl();
    let prop_inner_x = inner_x + CELL_PAD + if rtl { 0.0 } else { PROP_INSET };
    let prop_inner_w = (inner_w - 2.0 * CELL_PAD - PROP_INSET).max(1.0);
    collect_kanban_card_props(
        ctx,
        row,
        visible_prop_ids,
        select_caches,
        prop_inner_w,
        prop_lines,
    );
    let title_col_id = kanban_title_column_id(ctx.data);
    let title_inner_w = (inner_w - 2.0 * CELL_PAD).max(1.0);
    let auth = &ctx.ui_state.authoring;
    let active_edit = if *active_claimed {
        None
    } else {
        let found = auth.active_cell.as_ref().filter(|edit| {
            edit.row_id == row.row_id
                && auth
                    .kanban_cell_origin
                    .as_deref()
                    .is_none_or(|origin| origin == bucket_key)
        });
        if found.is_some() {
            *active_claimed = true;
        }
        found
    };
    let title_editing = active_edit.is_some_and(|edit| edit.column_id == title_col_id);
    let title_laid = layout_rich_cell_sized(
        ctx,
        &row.title,
        TYPOGRAPHY.font_sm_px,
        CELL_LINE_H,
        500.0,
        ctx.palette.text_primary,
        title_inner_w,
        title_editing,
        align,
        (&row.row_id, CellSlot::Title),
    );
    let title_lines = title_laid.as_ref().map_or(1, |l| l.lines().len().max(1));
    let title_h = title_lines as f32 * CELL_LINE_H + 2.0 * CELL_PAD;
    let show_type_icon = ctx
        .view
        .header
        .as_ref()
        .is_none_or(|h| h.icon_column.as_deref() == Some("type"));
    let icon_h = if show_type_icon { 32.0 } else { 0.0 };

    let empty_rt = blocksuite_playground_doc::read::RichText::default();
    let active_rich_prop_laid: Option<(
        String,
        std::sync::Arc<crate::rich_text::LaidOutRichParagraph>,
    )> = active_edit
        .filter(|ed| ed.error.is_none() && ed.col_type == "rich-text")
        .and_then(|ed| {
            let is_visible = prop_lines
                .iter()
                .any(|p| p.column.id == ed.column_id && matches!(&p.value, KanbanValue::Text(_)));
            if !is_visible {
                return None;
            }
            let rt = match ctx.data.cell(&row.row_id, &ed.column_id) {
                Some(blocksuite_playground_doc::read::DatabaseCellValue::RichText(rt)) => rt,
                _ => &empty_rt,
            };
            let laid = layout_rich_cell_sized(
                ctx,
                rt,
                TYPOGRAPHY.font_xs_px,
                18.0,
                400.0,
                ctx.palette.text_primary,
                prop_inner_w,
                true,
                align,
                (&row.row_id, CellSlot::Column(&ed.column_id)),
            )?;
            Some((ed.column_id.clone(), laid))
        });
    let extra_prop_h = active_rich_prop_laid.as_ref().map_or(0.0, |(_, l)| {
        ((l.lines().len().max(1) as f32 * 18.0 + 2.0).max(20.0)) - 20.0
    });

    let prop_height = |prop: &KanbanProp<'_>| match &prop.value {
        KanbanValue::Pills { height, .. } => CELL_H.max(height + 2.0 * CELL_PAD),
        KanbanValue::Text(_)
            if active_rich_prop_laid
                .as_ref()
                .is_some_and(|(id, _)| id == &prop.column.id) =>
        {
            CELL_H + extra_prop_h
        }
        _ => CELL_H,
    };
    let border = if ctx.form_factor.is_touch_form_factor() {
        0.5
    } else {
        1.0
    };
    let divider = if !prop_lines.is_empty() && !ctx.form_factor.is_touch_form_factor() {
        0.5
    } else {
        0.0
    };
    let header_h = 2.0 * CARD_PAD + title_h + icon_h + divider;
    let body_h = if prop_lines.is_empty() {
        0.0
    } else {
        2.0 * CARD_PAD
            + prop_lines.iter().map(prop_height).sum::<f32>()
            + prop_lines.len().saturating_sub(1) as f32 * PROP_GAP
    };
    let card_h = 2.0 * border + header_h + body_h;
    let card_rect = FlowRect::new(card_x, cy, card_w, card_h);
    let card_bg = match ctx.theme {
        crate::theme::PlaygroundTheme::Light => ctx.palette.background,
        crate::theme::PlaygroundTheme::Dark => ctx.palette.panel,
    };
    let shadow_alpha = match ctx.theme {
        crate::theme::PlaygroundTheme::Light => 0.05,
        crate::theme::PlaygroundTheme::Dark => 0.22,
    };
    // Subtle 2px drop-shadow layer (`kanban/pc/card.ts`: `box-shadow: 0px 2px 3px 0px rgba(0,0,0,0.05)`).
    prims.push(DatabasePrim::Quad {
        rect: FlowRect::new(
            card_rect.x + 2.0,
            card_rect.bottom(),
            (card_rect.w - 4.0).max(1.0),
            2.0,
        ),
        fill: Some(ui::Hsla::black().opacity(shadow_alpha)),
        border: None,
        radius: 2.0,
        dashed: false,
    });
    let card_selected = !ctx.mobile_readonly
        && ctx.ui_state.authoring.active_cell.is_none()
        && ctx
            .ui_state
            .selected_kanban_cards
            .iter()
            .any(|(gk, rid)| gk == bucket_key && rid == &row.row_id);
    let focused_cell_col = (!ctx.mobile_readonly && ctx.ui_state.authoring.active_cell.is_none())
        .then_some(())
        .and_then(|_| {
            let (r, c) = ctx.ui_state.focused_cell.as_ref()?;
            let group_matches = ctx
                .ui_state
                .focused_group
                .as_deref()
                .is_none_or(|g| g == bucket_key);
            (r == &row.row_id && group_matches).then_some(c.as_str())
        });
    prims.push(DatabasePrim::Quad {
        rect: card_rect,
        fill: Some(card_bg),
        border: Some(if card_selected {
            ctx.palette.brand
        } else {
            ctx.inside_border()
        }),
        radius: 8.0,
        dashed: false,
    });
    if !ctx.mobile_readonly {
        authoring_hits.push(DatabaseAuthoringHit {
            rect: card_rect,
            kind: DatabaseAuthoringHitKind::KanbanCardDragRegion {
                row_id: row.row_id.clone(),
                column_id: group_col_id.to_string(),
                origin_bucket_key: bucket_key.to_string(),
            },
            scrolls_x: true,
        });
    }
    let title_rect = FlowRect::new(inner_x, card_rect.y + border + CARD_PAD, inner_w, title_h);
    let title_content = FlowRect::new(
        title_rect.x + CELL_PAD,
        title_rect.y + CELL_PAD,
        title_inner_w,
        title_h - 2.0 * CELL_PAD,
    );
    if title_editing {
        prims.push(DatabasePrim::Quad {
            rect: title_rect,
            fill: Some(ctx.palette.background),
            border: Some(ctx.palette.brand),
            radius: 4.0,
            dashed: false,
        });
        if let Some(laid) = title_laid {
            let (prim, active) = kanban_active_rich_cell_from_laid(
                &row.row_id,
                title_col_id,
                laid,
                title_rect,
                title_content,
            );
            prims.push(prim);
            *active_cell = Some(active);
        }
    } else {
        if focused_cell_col == Some(title_col_id) {
            prims.push(DatabasePrim::Quad {
                rect: title_rect,
                fill: None,
                border: Some(ctx.palette.brand),
                radius: 4.0,
                dashed: false,
            });
        }
        if let Some(laid) = title_laid {
            prims.push(kanban_rich_cell_prim(laid, title_content));
        }
    }
    if show_type_icon {
        let icon_x = if rtl {
            card_rect.right() - CARD_PAD - border - 24.0
        } else {
            inner_x + border
        };
        let icon_y = title_rect.bottom() + 8.0;
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(icon_x, icon_y, 24.0, 24.0),
            fill: Some(ctx.palette.background_secondary),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(icon_x + 4.0, icon_y + 4.0, 16.0, 16.0),
            icon: IconPaint::from_def(row_icon),
            color: ctx.palette.icon,
        });
    }
    if !ctx.mobile_readonly {
        authoring_hits.push(DatabaseAuthoringHit {
            rect: title_rect,
            kind: DatabaseAuthoringHitKind::EditCell {
                row_id: row.row_id.clone(),
                column_id: title_col_id.to_string(),
                col_type: "title".to_string(),
            },
            scrolls_x: true,
        });
    }

    if divider > 0.0 {
        // CSS border-bottom occupies at least one device pixel without changing its color.
        let bottom = card_rect.y + border + header_h;
        let (y, height) = ui_kit::snap_hairline_span(
            bottom - divider,
            bottom,
            ctx.window.scale_factor(),
            ui_kit::HairlineAlign::End,
        );
        prims.push(DbRenderCtx::hairline(
            FlowRect::new(card_rect.x + 1.0, y, (card_rect.w - 2.0).max(1.0), height),
            ctx.inside_border(),
        ));
    }

    let mut prop_y = card_rect.y + border + header_h + CARD_PAD;
    for prop in prop_lines.drain(..) {
        let this_prop_h = prop_height(&prop);
        let prop_rect = FlowRect::new(inner_x, prop_y, inner_w, this_prop_h);
        let py = prop_y + CELL_PAD;
        let col_id = &prop.column.id;
        let col_type = prop.column.column_type.as_str();
        let active_property = active_edit.filter(|edit| edit.column_id == *col_id);
        let active_rich_property = active_property.is_some_and(|ed| ed.error.is_none())
            && active_rich_prop_laid
                .as_ref()
                .is_some_and(|(cid, _)| cid == col_id);
        if active_rich_property && matches!(&prop.value, KanbanValue::Text(_)) {
            prims.push(DatabasePrim::Quad {
                rect: prop_rect,
                fill: Some(ctx.palette.background),
                border: Some(ctx.palette.brand),
                radius: 3.0,
                dashed: false,
            });
        } else if active_property.is_none() && focused_cell_col == Some(col_id.as_str()) {
            prims.push(DatabasePrim::Quad {
                rect: prop_rect,
                fill: None,
                border: Some(ctx.palette.brand),
                radius: 4.0,
                dashed: false,
            });
        }
        let icon_x = if rtl {
            prop_rect.right() - CELL_PAD - PROP_ICON
        } else {
            inner_x + CELL_PAD
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                icon_x,
                py + (CELL_LINE_H - PROP_ICON) * 0.5,
                PROP_ICON,
                PROP_ICON,
            ),
            icon: IconPaint::named(super::column_icon_name(col_type)),
            color: ctx.palette.icon,
        });
        let inner_x = prop_inner_x;
        let inner_w = prop_inner_w;
        match prop.value {
            KanbanValue::Pills { pills, .. } => {
                let is_editing = active_property.is_some();
                if is_editing {
                    *popover_anchor = Some(DatabasePopoverAnchor {
                        rect: prop_rect,
                        scrolls_x: true,
                    });
                }
                for pill in pills {
                    let px_pos = if ctx.direction.is_rtl() {
                        inner_x + inner_w - pill.x_offset - pill.w
                    } else {
                        inner_x + pill.x_offset
                    };
                    let pill_y = py + pill.y_offset;
                    prims.push(DatabasePrim::Quad {
                        rect: FlowRect::new(px_pos, pill_y, pill.w, PILL_H),
                        fill: Some(pill.bg),
                        border: is_editing.then_some(ctx.palette.brand),
                        radius: 4.0,
                        dashed: false,
                    });
                    prims.push(DatabasePrim::Text {
                        x: px_pos + 6.0,
                        y: pill_y,
                        layout: pill.layout,
                        clip: Some(FlowRect::new(
                            px_pos + 3.0,
                            pill_y,
                            (pill.w - 6.0).max(1.0),
                            PILL_H,
                        )),
                    });
                }
                if !ctx.mobile_readonly {
                    authoring_hits.push(DatabaseAuthoringHit {
                        rect: prop_rect,
                        kind: DatabaseAuthoringHitKind::EditCell {
                            row_id: row.row_id.clone(),
                            column_id: col_id.clone(),
                            col_type: col_type.to_owned(),
                        },
                        scrolls_x: true,
                    });
                }
            }
            KanbanValue::Checkbox(checked) => {
                let icon_name = if checked {
                    "CheckBoxCheckSolidIcon"
                } else {
                    "CheckBoxUnIcon"
                };
                let icon_x = if ctx.direction.is_rtl() {
                    inner_x + inner_w - 15.0
                } else {
                    inner_x
                };
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(icon_x, py + 1.5, 15.0, 15.0),
                    icon: crate::theme::IconPaint::named(icon_name),
                    color: if checked {
                        ctx.palette.brand
                    } else {
                        ctx.palette.icon
                    },
                });
                if !ctx.mobile_readonly {
                    hits.push(DatabaseHitTarget {
                        rect: prop_rect,
                        kind: DatabaseHitKind::ToggleCheckbox {
                            row_id: row.row_id.clone(),
                            column_id: col_id.clone(),
                            current: checked,
                        },
                        scrolls_x: true,
                    });
                }
            }
            KanbanValue::Progress {
                ratio,
                is_complete,
                label,
            } => {
                let (ratio, is_complete, label) = ctx
                    .ui_state
                    .authoring
                    .progress_preview
                    .as_ref()
                    .filter(|p| p.row_id == row.row_id && p.column_id == *col_id)
                    .map_or((ratio, is_complete, label), |p| {
                        format_database_progress(p.value as f64)
                    });
                let bar_w = (inner_w - 40.0).max(24.0);
                let bar_y = py + 5.0;
                ctx.push_progress_bar(prims, inner_x, bar_y, bar_w, ratio, is_complete);
                prims.push(ctx.single_line_clipped(
                    &label,
                    InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px,
                        500.0,
                        ctx.palette.text_secondary,
                    ),
                    inner_x + bar_w + 6.0,
                    py,
                    34.0,
                    18.0,
                    InlineAlign::Right,
                ));
                if !ctx.mobile_readonly {
                    authoring_hits.push(DatabaseAuthoringHit {
                        rect: FlowRect::new(inner_x, py, bar_w, 18.0),
                        kind: DatabaseAuthoringHitKind::SetProgress {
                            row_id: row.row_id.clone(),
                            column_id: col_id.clone(),
                        },
                        scrolls_x: true,
                    });
                }
            }
            KanbanValue::Text(text) => {
                if let Some(ed) = active_property {
                    let value_rect = FlowRect::new(inner_x, prop_rect.y, inner_w, this_prop_h);
                    if col_type == "date" {
                        *popover_anchor = Some(DatabasePopoverAnchor {
                            rect: prop_rect,
                            scrolls_x: true,
                        });
                        prims.push(DatabasePrim::Quad {
                            rect: value_rect,
                            fill: Some(ctx.palette.background),
                            border: Some(ctx.palette.brand),
                            radius: 3.0,
                            dashed: false,
                        });
                    }
                    if let Some(err) = &ed.error {
                        *active_cell = Some(DatabaseActiveCellLayout {
                            rect: value_rect,
                            scrolls_x: true,
                            cell: Some((row.row_id.clone(), col_id.clone())),
                            rich_hit: None,
                        });
                        prims.push(
                            ctx.single_line_clipped(
                                err.t(ctx.locale),
                                InlineStyle::new(
                                    FONT_SANS,
                                    TYPOGRAPHY.font_xs_px,
                                    400.0,
                                    ctx.theme
                                        .css_var("--affine-v2-status-error")
                                        .unwrap_or(ctx.palette.brand),
                                ),
                                inner_x,
                                py,
                                inner_w,
                                18.0,
                                align,
                            ),
                        );
                    } else if let Some((_, laid)) = active_rich_prop_laid
                        .as_ref()
                        .filter(|(cid, _)| cid == col_id)
                    {
                        let content =
                            FlowRect::new(inner_x, py, inner_w, this_prop_h - 2.0 * CELL_PAD);
                        let (prim, active) = kanban_active_rich_cell_from_laid(
                            &row.row_id,
                            col_id,
                            laid.clone(),
                            prop_rect,
                            content,
                        );
                        prims.push(prim);
                        *active_cell = Some(active);
                    } else {
                        *active_cell = Some(DatabaseActiveCellLayout {
                            rect: value_rect,
                            scrolls_x: true,
                            cell: Some((row.row_id.clone(), col_id.clone())),
                            rich_hit: None,
                        });
                    }
                } else if !text.is_empty() {
                    prims.push(ctx.single_line_clipped(
                        &text,
                        InlineStyle::new(
                            FONT_SANS,
                            TYPOGRAPHY.font_xs_px,
                            400.0,
                            ctx.palette.text_secondary,
                        ),
                        inner_x,
                        py,
                        inner_w,
                        18.0,
                        align,
                    ));
                }
                if !ctx.mobile_readonly && is_editable_column_type(col_type) {
                    let hit_rect = if active_property.is_some() && !active_rich_property {
                        FlowRect::new(inner_x, prop_rect.y, inner_w, this_prop_h)
                    } else {
                        prop_rect
                    };
                    authoring_hits.push(DatabaseAuthoringHit {
                        rect: hit_rect,
                        kind: DatabaseAuthoringHitKind::EditCell {
                            row_id: row.row_id.clone(),
                            column_id: col_id.clone(),
                            col_type: col_type.to_owned(),
                        },
                        scrolls_x: true,
                    });
                }
            }
        }
        prop_y += this_prop_h + PROP_GAP;
    }

    row_ops::push_touch_row_ops(
        ctx,
        &row.row_id,
        Some(bucket_key),
        card_rect,
        card_rect.y + 8.0,
        prims,
        authoring_hits,
        popover_anchor,
    );
    if !ctx.mobile_readonly
        && !ctx.form_factor.is_touch_form_factor()
        && ctx.ui_state.authoring.row_menu.as_ref().is_some_and(|m| {
            m.origin_bucket_key.as_deref() == Some(bucket_key) && m.row_id == row.row_id
        })
    {
        *popover_anchor = Some(DatabasePopoverAnchor {
            rect: FlowRect::new(
                (card_rect.right() - 28.0).max(card_rect.x),
                card_rect.y + 4.0,
                24.0,
                24.0,
            ),
            scrolls_x: true,
        });
    }
    if ctx.mobile_readonly {
        hits.push(DatabaseHitTarget {
            rect: card_rect,
            kind: DatabaseHitKind::OpenRecord {
                row_id: row.row_id.clone(),
            },
            scrolls_x: true,
        });
    }
    card_h
}
