//! Single-card layout and property-line painter for the `affine:database` Kanban view.

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseColumn, DatabaseRow};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, TYPOGRAPHY},
};

use super::{
    DatabaseActiveCellLayout, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitKind,
    DatabaseHitTarget, DatabasePopoverAnchor,
    cell_editor::{
        is_editable_column_type, kanban_active_rich_cell_from_laid, layout_rich_cell_sized,
        rich_cell_prim,
    },
    column_ops::{SelectColumnStyleCache, for_each_select_cell_id},
    format_database_date, format_database_progress, format_number_cell,
    render::{DatabasePrim, DbRenderCtx},
    resolve_rich_text_display,
    rich_cell_cache::CellSlot,
    row_ops,
};

const CARD_PAD: f32 = 8.0;
const PILL_H: f32 = 20.0;
const PILL_GAP_X: f32 = 4.0;
const PILL_GAP_Y: f32 = 4.0;
const PROP_GAP: f32 = 4.0;

enum KanbanProp {
    Text {
        col_id: String,
        col_type: String,
        text: String,
    },
    Pills {
        col_id: String,
        col_type: String,
        pills: Vec<PlacedPill>,
        height: f32,
    },
    Checkbox {
        col_id: String,
        label: String,
        checked: bool,
    },
    Progress {
        col_id: String,
        ratio: f32,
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
    visible_prop_ids: &[&'a DatabaseColumn],
    select_caches: &mut [Option<SelectColumnStyleCache<'a>>],
    inner_w: f32,
) -> Vec<KanbanProp> {
    let mut prop_lines: Vec<KanbanProp> = Vec::new();
    for (col_idx, col) in visible_prop_ids.iter().enumerate() {
        let val = ctx.data.cell(&row.row_id, &col.id);
        let Some(val) = val.filter(|v| !v.is_empty()) else {
            if !ctx.mobile_readonly
                && is_editable_column_type(&col.column_type)
                && col.column_type != "checkbox"
                && col.column_type != "progress"
            {
                prop_lines.push(KanbanProp::Text {
                    col_id: col.id.clone(),
                    col_type: col.column_type.clone(),
                    text: format!("+ {}", col.name),
                });
            }
            continue;
        };
        match col.column_type.as_str() {
            "select" | "multi-select" => {
                let (pills, height) =
                    if let Some(cache) = select_caches.get_mut(col_idx).and_then(Option::as_mut) {
                        layout_wrapped_pills(ctx, cache, val, inner_w)
                    } else {
                        let mut fallback = SelectColumnStyleCache::new(Some(col), ctx.theme);
                        layout_wrapped_pills(ctx, &mut fallback, val, inner_w)
                    };
                if !pills.is_empty() {
                    prop_lines.push(KanbanProp::Pills {
                        col_id: col.id.clone(),
                        col_type: col.column_type.clone(),
                        pills,
                        height,
                    });
                }
            }
            "progress" => {
                if let Some(p) = val.as_i64() {
                    let (ratio, lbl) = format_database_progress(p);
                    prop_lines.push(KanbanProp::Progress {
                        col_id: col.id.clone(),
                        ratio,
                        label: lbl,
                    });
                }
            }
            "number" => {
                if let Some(n) = val.as_f64() {
                    prop_lines.push(KanbanProp::Text {
                        col_id: col.id.clone(),
                        col_type: col.column_type.clone(),
                        text: format_number_cell(n, &col.data),
                    });
                }
            }
            "date" => {
                if let Some(ts) = val.as_i64() {
                    prop_lines.push(KanbanProp::Text {
                        col_id: col.id.clone(),
                        col_type: col.column_type.clone(),
                        text: format_database_date(ts, (ctx.offset_at_ms)(ts)),
                    });
                }
            }
            "checkbox" => {
                let checked = val.as_bool().unwrap_or(false);
                prop_lines.push(KanbanProp::Checkbox {
                    col_id: col.id.clone(),
                    label: col.name.clone(),
                    checked,
                });
            }
            _ => {
                let resolved = match val {
                    blocksuite_playground_doc::read::DatabaseCellValue::RichText(rt) => {
                        Some(resolve_rich_text_display(rt, ctx.page_titles, ctx.locale))
                    }
                    _ => val.as_str().map(str::to_string),
                };
                if let Some(s) = resolved
                    && !s.trim().is_empty()
                {
                    prop_lines.push(KanbanProp::Text {
                        col_id: col.id.clone(),
                        col_type: col.column_type.clone(),
                        text: s,
                    });
                }
            }
        }
    }
    prop_lines
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_kanban_card<'a>(
    ctx: &DbRenderCtx<'a>,
    row: &DatabaseRow,
    group_col_id: &str,
    bucket_key: &str,
    visible_prop_ids: &[&'a DatabaseColumn],
    select_caches: &mut [Option<SelectColumnStyleCache<'a>>],
    card_x: f32,
    cy: f32,
    card_w: f32,
    align: InlineAlign,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
    active_cell: &mut Option<DatabaseActiveCellLayout>,
) -> f32 {
    let inner_x = card_x + CARD_PAD;
    let inner_w = (card_w - 2.0 * CARD_PAD).max(1.0);
    let prop_lines = collect_kanban_card_props(ctx, row, visible_prop_ids, select_caches, inner_w);
    let title_col_id = ctx
        .data
        .columns
        .iter()
        .find(|c| c.column_type == "title")
        .map_or("title", |c| c.id.as_str());
    let title_inner_x = inner_x;
    let title_inner_w = inner_w;
    let title_editing = ctx
        .ui_state
        .authoring
        .active_cell
        .as_ref()
        .is_some_and(|e| e.row_id == row.row_id && e.column_id == title_col_id);
    let title_laid = layout_rich_cell_sized(
        ctx,
        &row.title,
        TYPOGRAPHY.font_sm_px,
        20.0,
        500.0,
        ctx.palette.text_primary,
        title_inner_w,
        title_editing,
        align,
        (&row.row_id, CellSlot::Title),
    );
    let title_lines = title_laid.as_ref().map_or(1, |l| l.lines().len().max(1));
    let title_h = (title_lines as f32 * 20.0 + 4.0).max(24.0);

    let empty_rt = blocksuite_playground_doc::read::RichText::default();
    let active_rich_prop_laid: Option<(String, std::sync::Arc<crate::rich_text::LaidOutRichParagraph>)> =
        ctx.ui_state
            .authoring
            .active_cell
            .as_ref()
            .filter(|ed| ed.row_id == row.row_id && ed.error.is_none() && ed.col_type == "rich-text")
            .and_then(|ed| {
                let is_visible = prop_lines.iter().any(|p| {
                    matches!(p, KanbanProp::Text { col_id, col_type, .. } if col_id == &ed.column_id && col_type == "rich-text")
                });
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
                    (inner_w - 4.0).max(1.0),
                    true,
                    align,
                    (&row.row_id, CellSlot::Column(&ed.column_id)),
                )?;
                Some((ed.column_id.clone(), laid))
            });
    let extra_prop_h = active_rich_prop_laid.as_ref().map_or(0.0, |(_, l)| {
        ((l.lines().len().max(1) as f32 * 18.0 + 2.0).max(20.0)) - 20.0
    });

    let prop_height = |prop: &KanbanProp| match prop {
        KanbanProp::Pills { height, .. } => *height,
        KanbanProp::Text {
            col_id, col_type, ..
        } if col_type == "rich-text"
            && active_rich_prop_laid
                .as_ref()
                .is_some_and(|(cid, _)| cid == col_id) =>
        {
            20.0 + extra_prop_h
        }
        _ => 20.0,
    };

    let header_h = CARD_PAD + title_h + CARD_PAD;
    let body_h = if prop_lines.is_empty() {
        0.0
    } else {
        CARD_PAD
            + prop_lines.iter().map(prop_height).sum::<f32>()
            + prop_lines.len().saturating_sub(1) as f32 * PROP_GAP
            + CARD_PAD
    };
    let card_h = header_h + body_h;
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
    prims.push(DatabasePrim::Quad {
        rect: card_rect,
        fill: Some(card_bg),
        border: Some(ctx.inside_border()),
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
    let title_rect = FlowRect::new(
        card_rect.x + CARD_PAD - 2.0,
        card_rect.y + CARD_PAD - 2.0,
        (card_w - 2.0 * CARD_PAD + 4.0).max(1.0),
        title_h,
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
                title_inner_x,
                title_inner_w,
                title_rect,
                24.0,
            );
            prims.push(prim);
            *active_cell = Some(active);
        }
    } else if let Some(laid) = title_laid {
        prims.push(rich_cell_prim(
            laid,
            title_inner_x,
            title_inner_w,
            title_rect,
            24.0,
        ));
    } else {
        prims.push(ctx.single_line_clipped(
            Key::EditorCommonUntitled.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_sm_px,
                500.0,
                ctx.palette.placeholder,
            ),
            title_inner_x,
            card_rect.y + 6.0,
            title_inner_w,
            22.0,
            align,
        ));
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

    if !prop_lines.is_empty() {
        // `.card-header.has-divider`: subtle hairline between header and property body.
        prims.push(DbRenderCtx::hairline(
            FlowRect::new(
                card_rect.x + 1.0,
                card_rect.y + header_h,
                (card_rect.w - 2.0).max(1.0),
                1.0,
            ),
            ctx.inside_border().opacity(0.75),
        ));
    }

    let mut py = card_rect.y + header_h + CARD_PAD;
    for prop in prop_lines {
        let this_prop_h = prop_height(&prop);
        let prop_rect = FlowRect::new(inner_x, py, inner_w, this_prop_h);
        match prop {
            KanbanProp::Pills {
                col_id,
                col_type,
                pills,
                ..
            } => {
                let is_editing = ctx
                    .ui_state
                    .authoring
                    .active_cell
                    .as_ref()
                    .is_some_and(|e| e.row_id == row.row_id && e.column_id == col_id);
                if is_editing {
                    *popover_anchor = Some(DatabasePopoverAnchor {
                        rect: prop_rect,
                        scrolls_x: true,
                    });
                }
                for pill in pills {
                    let px_pos = if ctx.direction.is_rtl() {
                        card_rect.right() - CARD_PAD - pill.x_offset - pill.w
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
                            column_id: col_id,
                            col_type,
                        },
                        scrolls_x: true,
                    });
                }
            }
            KanbanProp::Checkbox {
                col_id,
                label,
                checked,
            } => {
                let icon_name = if checked {
                    "CheckBoxCheckSolidIcon"
                } else {
                    "CheckBoxUnIcon"
                };
                let icon_x = if ctx.direction.is_rtl() {
                    card_rect.right() - CARD_PAD - 15.0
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
                let text_x = if ctx.direction.is_rtl() {
                    inner_x
                } else {
                    inner_x + 20.0
                };
                prims.push(ctx.single_line_clipped(
                    &label,
                    InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px,
                        400.0,
                        ctx.palette.text_secondary,
                    ),
                    text_x,
                    py,
                    (inner_w - 20.0).max(1.0),
                    18.0,
                    align,
                ));
                if !ctx.mobile_readonly {
                    hits.push(DatabaseHitTarget {
                        rect: prop_rect,
                        kind: DatabaseHitKind::ToggleCheckbox {
                            row_id: row.row_id.clone(),
                            column_id: col_id,
                            current: checked,
                        },
                        scrolls_x: true,
                    });
                }
            }
            KanbanProp::Progress {
                col_id,
                ratio,
                label,
            } => {
                let (ratio, label) = ctx
                    .ui_state
                    .authoring
                    .progress_preview
                    .as_ref()
                    .filter(|p| p.row_id == row.row_id && p.column_id == col_id)
                    .map_or((ratio, label), |p| format_database_progress(p.value));
                let bar_w = (inner_w - 40.0).max(24.0);
                let bar_y = py + 5.0;
                ctx.push_progress_bar(prims, inner_x, bar_y, bar_w, ratio);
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
                            column_id: col_id,
                        },
                        scrolls_x: true,
                    });
                }
            }
            KanbanProp::Text {
                col_id,
                col_type,
                text,
            } => {
                let active_ed = ctx
                    .ui_state
                    .authoring
                    .active_cell
                    .as_ref()
                    .filter(|e| e.row_id == row.row_id && e.column_id == col_id);
                if let Some(ed) = active_ed {
                    if col_type == "date" {
                        *popover_anchor = Some(DatabasePopoverAnchor {
                            rect: prop_rect,
                            scrolls_x: true,
                        });
                    }
                    if matches!(col_type.as_str(), "select" | "multi-select") {
                        *popover_anchor = Some(DatabasePopoverAnchor {
                            rect: prop_rect,
                            scrolls_x: true,
                        });
                    } else {
                        prims.push(DatabasePrim::Quad {
                            rect: prop_rect,
                            fill: Some(ctx.palette.background),
                            border: Some(ctx.palette.brand),
                            radius: 3.0,
                            dashed: false,
                        });
                        if let Some(err) = &ed.error {
                            *active_cell = Some(DatabaseActiveCellLayout {
                                rect: prop_rect,
                                scrolls_x: true,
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
                                    inner_x + 2.0,
                                    py,
                                    (inner_w - 4.0).max(1.0),
                                    18.0,
                                    align,
                                ),
                            );
                        } else if col_type == "rich-text" {
                            if let Some((_, laid)) = active_rich_prop_laid
                                .as_ref()
                                .filter(|(cid, _)| cid == &col_id)
                            {
                                let (prim, active) = kanban_active_rich_cell_from_laid(
                                    &row.row_id,
                                    &col_id,
                                    laid.clone(),
                                    inner_x + 2.0,
                                    (inner_w - 4.0).max(1.0),
                                    prop_rect,
                                    20.0,
                                );
                                prims.push(prim);
                                *active_cell = Some(active);
                            }
                        } else {
                            *active_cell = Some(DatabaseActiveCellLayout {
                                rect: prop_rect,
                                scrolls_x: true,
                                rich_hit: None,
                            });
                        }
                    }
                } else {
                    let is_placeholder = text.starts_with("+ ");
                    prims.push(ctx.single_line_clipped(
                        &text,
                        InlineStyle::new(
                            FONT_SANS,
                            TYPOGRAPHY.font_xs_px,
                            400.0,
                            if is_placeholder {
                                ctx.palette.placeholder
                            } else {
                                ctx.palette.text_secondary
                            },
                        ),
                        inner_x,
                        py,
                        inner_w,
                        18.0,
                        align,
                    ));
                }
                if !ctx.mobile_readonly && is_editable_column_type(&col_type) {
                    authoring_hits.push(DatabaseAuthoringHit {
                        rect: prop_rect,
                        kind: DatabaseAuthoringHitKind::EditCell {
                            row_id: row.row_id.clone(),
                            column_id: col_id,
                            col_type,
                        },
                        scrolls_x: true,
                    });
                }
            }
        }
        py += this_prop_h + PROP_GAP;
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
