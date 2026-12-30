//! Database toolbar and screen-space rule popovers
//! for `affine:database`, persisting rules losslessly to `DataView` JSON (`0.27.5` wire format).

mod filter_panel;
mod group_panel;
mod group_panel_submenu;
mod json_ops;
mod new_record;
mod panel_chrome;
mod panels;
mod sort_panel;
mod toolbar;

use blocksuite_playground_doc::read::{DatabaseData, DatabaseView};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::{Key, Locale},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

pub(super) use super::render::{DatabasePrim, DbRenderCtx};
pub(super) use super::{
    COLUMN_TYPES, DatabaseUiState, DatabaseViewAction, InlineAxis,
    authoring::{ActiveToolbarPanel, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    calendar_edit::resolve_calendar_date_columns,
    cell_editor::parse_date_input_ms,
    column_icon_name,
    column_ops::{has_title_column, implicit_title_col_id},
    format_database_date, resolve_tag_color,
    row_ops::{ROW_MENU_ITEM_H, push_menu_item},
    view_settings::{implicit_title_property, property_hidden, settings_properties},
};

pub use group_panel::GroupSettingSubmenu;
pub(in crate::database) use group_panel::{
    clamp_group_settings_height, group_settings_scroll_limit_with_ctx,
};
pub(super) use group_panel::{
    effective_hide_empty, group_partition_bounds, is_date_group_column, resolve_setting_groups,
};
pub(in crate::database) use json_ops::append_filter_group_json;
use json_ops::parse_filter_chips;
pub use json_ops::{
    FilterRuleItem, append_filter_rule_json, build_group_by_for_column, clear_sort_rules_json,
    default_operator_for_column_type, filter_op_label, filter_op_takes_no_arg,
    normalize_operator_for_column_type, operators_for_column_type, parse_sort_rules,
    remove_filter_child_from_group_json, remove_filter_condition_json, remove_filter_group_json,
    remove_sort_rule_json, rule_to_condition_json, set_sort_rule_column_json,
    set_sort_rule_dir_json, toggle_filter_group_op_json, upsert_sort_rule_json,
};
pub(super) use json_ops::{append_filter_condition_to_group_json, insert_filter_condition};
pub(super) use panels::group_by_candidates;
use panels::removes_grouping;
pub use toolbar::{desktop_view_tools_hover_only, view_toolbar_active_rules};
pub(super) use toolbar::{
    render_active_rule_chips, render_inline_toolbar_triggers, render_view_toolbar,
};

/// Active step inside the Sort toolbar panel (`0.27.5` `popCreateSort` vs `popSortRoot`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortPanelStep {
    #[default]
    Root,
    AddSort,
    EditColumn {
        index: usize,
    },
    EditOrder {
        index: usize,
    },
}

/// Active step inside the Filter toolbar panel (`0.27.5` `New filter` vs condition/group editor).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterPanelStep {
    #[default]
    ConditionDraft,
    NewFilter {
        target_group: Option<usize>,
    },
    GroupEditor {
        index: usize,
    },
}

/// Resolved sortable / filterable column variable (including implicit `Title`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::database) struct ViewVariable {
    pub id: String,
    pub name: String,
    pub col_type: String,
}

/// Collect all user-facing column variables in view order, ensuring the implicit `Title` column
/// is present even when `data.columns` omits an explicit `title` entry.
pub(in crate::database) fn resolve_view_variables(
    data: &DatabaseData,
    view: &DatabaseView,
    locale: Locale,
) -> Vec<ViewVariable> {
    let mut out = Vec::new();
    let title_fallback = Key::EditorDatabaseColumnTitle.t(locale).to_string();
    let title_id = has_title_column(data, view).then(|| implicit_title_col_id(data, view));

    if let Some(tid) = title_id {
        let schema = data.columns.iter().find(|c| c.id == tid);
        let name = schema
            .map(|c| c.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| title_fallback.clone());
        let col_type = schema.map_or_else(|| "title".to_string(), |c| c.column_type.clone());
        out.push(ViewVariable {
            id: tid.to_string(),
            name,
            col_type,
        });
    }

    for vc in &view.columns {
        if vc.id == "type" || title_id == Some(vc.id.as_str()) {
            continue;
        }
        if let Some(col) = data.columns.iter().find(|c| c.id == vc.id)
            && !out.iter().any(|v| v.id == col.id)
        {
            out.push(ViewVariable {
                id: col.id.clone(),
                name: col.name.clone(),
                col_type: col.column_type.clone(),
            });
        }
    }

    for col in &data.columns {
        if col.id == "type"
            || title_id == Some(col.id.as_str())
            || out.iter().any(|v| v.id == col.id)
        {
            continue;
        }
        out.push(ViewVariable {
            id: col.id.clone(),
            name: col.name.clone(),
            col_type: col.column_type.clone(),
        });
    }

    out
}

/// Transient draft rule inside the Filter panel before clicking Apply.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FilterDraftState {
    pub column_id: String,
    pub function: String,
    pub value: String,
}

impl Default for FilterDraftState {
    fn default() -> Self {
        Self {
            column_id: String::new(),
            function: "is".to_string(),
            value: String::new(),
        }
    }
}

/// Compute the screen-space `(width, height)` for an open toolbar popover (`Filter` / `Sort` /
/// `GroupBy`).
pub(super) fn measure_toolbar_panel_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel: ActiveToolbarPanel,
) -> (f32, f32) {
    match panel {
        ActiveToolbarPanel::Sort => sort_panel::measure_sort_panel_size(ctx, view, ctx.data),
        ActiveToolbarPanel::GroupSettings => group_panel::measure_group_settings_size(ctx, view),
        ActiveToolbarPanel::Filter => match ctx.ui_state.authoring.filter_step {
            FilterPanelStep::NewFilter { target_group } => {
                filter_panel::measure_new_filter_panel_size(ctx, view, ctx.data, target_group)
            }
            FilterPanelStep::GroupEditor { index } => {
                filter_panel::measure_group_editor_size(ctx, view, index)
            }
            FilterPanelStep::ConditionDraft => {
                let draft = &ctx.ui_state.authoring.filter_draft;
                let col = ctx.data.columns.iter().find(|c| c.id == draft.column_id);
                let col_type = if draft.column_id == "title" && col.is_none() {
                    "title"
                } else {
                    col.map_or("rich-text", |c| c.column_type.as_str())
                };
                let is_select = matches!(col_type, "select" | "multi-select");
                let opts_count = if is_select {
                    col.map_or(0, |c| c.select_options().len())
                } else {
                    0
                };
                let extra_chips_h =
                    if is_select && !filter_op_takes_no_arg(&draft.function) && opts_count > 0 {
                        30.0
                    } else {
                        0.0
                    };
                let existing = parse_filter_chips(
                    view.filter.as_ref(),
                    &ctx.data.columns,
                    ctx.offset_at_ms,
                    ctx.locale,
                );
                let rows_h = existing.len().min(5) as f32 * 24.0;
                (310.0, 108.0 + extra_chips_h + rows_h)
            }
        },
        _ => (
            248.0,
            (36.0 + 28.0 * panel_row_count(ctx.data, view, panel) as f32).min(360.0),
        ),
    }
}

/// Measure optional floating submenu size for an active toolbar panel (`Sort` add/column/order).
pub(super) fn measure_toolbar_submenu_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel: ActiveToolbarPanel,
) -> Option<(f32, f32)> {
    match panel {
        ActiveToolbarPanel::Sort => sort_panel::measure_sort_submenu_size(ctx, view, ctx.data),
        ActiveToolbarPanel::GroupSettings => {
            group_panel_submenu::measure_group_submenu_size(ctx, view)
        }
        _ => None,
    }
}

/// Paint an open toolbar popover at `panel_rect` (screen space) and return the screen-space rect
/// of its Filter value text input box when active.
pub(super) fn render_toolbar_panel_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel: ActiveToolbarPanel,
    panel_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<FlowRect> {
    match panel {
        ActiveToolbarPanel::Sort => {
            prims.push(DatabasePrim::Quad {
                rect: panel_rect,
                fill: Some(ctx.palette.background),
                border: Some(ctx.palette.border),
                radius: 8.0,
                dashed: false,
            });
            sort_panel::render_sort_panel_at(ctx, view, panel_rect, prims, hits);
            None
        }
        ActiveToolbarPanel::Filter => match ctx.ui_state.authoring.filter_step {
            FilterPanelStep::NewFilter { target_group } => {
                prims.push(DatabasePrim::Quad {
                    rect: panel_rect,
                    fill: Some(ctx.palette.background),
                    border: Some(ctx.palette.border),
                    radius: 8.0,
                    dashed: false,
                });
                filter_panel::render_new_filter_panel_at(
                    ctx,
                    view,
                    panel_rect,
                    target_group,
                    prims,
                    hits,
                );
                None
            }
            FilterPanelStep::GroupEditor { index } => {
                prims.push(DatabasePrim::Quad {
                    rect: panel_rect,
                    fill: Some(ctx.palette.background),
                    border: Some(ctx.palette.border),
                    radius: 8.0,
                    dashed: false,
                });
                filter_panel::render_group_editor_at(ctx, view, panel_rect, index, prims, hits);
                None
            }
            FilterPanelStep::ConditionDraft => {
                render_filter_panel_at(ctx, view, panel_rect, prims, hits)
            }
        },
        ActiveToolbarPanel::GroupSettings => {
            group_panel::render_group_settings_at(ctx, view, panel_rect, prims, hits);
            None
        }
        _ => {
            panels::render_column_list(ctx, view, panel, panel_rect, prims, hits);
            None
        }
    }
}

/// Paint the floating submenu card for `panel` at `submenu_rect`.
pub(super) fn render_toolbar_submenu_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel: ActiveToolbarPanel,
    submenu_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if panel == ActiveToolbarPanel::Sort {
        prims.push(DatabasePrim::Quad {
            rect: submenu_rect,
            fill: Some(ctx.palette.background),
            border: Some(ctx.palette.border),
            radius: 8.0,
            dashed: false,
        });
        sort_panel::render_sort_submenu_at(ctx, view, submenu_rect, prims, hits);
    } else if panel == ActiveToolbarPanel::GroupSettings {
        group_panel_submenu::render_group_submenu_at(ctx, view, submenu_rect, prims, hits);
    }
}

fn render_filter_panel_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<FlowRect> {
    let draft = &ctx.ui_state.authoring.filter_draft;
    let vars = resolve_view_variables(ctx.data, view, ctx.locale);
    let picked = vars
        .iter()
        .find(|v| v.id == draft.column_id)
        .or_else(|| vars.first());
    let col_id = picked.map_or("title", |v| v.id.as_str());
    let col = ctx.data.columns.iter().find(|c| c.id == col_id);
    let col_name = picked.map_or(Key::EditorDatabaseColumnTitle.t(ctx.locale), |v| {
        v.name.as_str()
    });
    let col_type = picked.map_or("title", |v| v.col_type.as_str());
    let op_func = normalize_operator_for_column_type(col_type, &draft.function, &draft.value);
    let op_label = filter_op_label(&op_func, ctx.locale);
    let needs_arg = !filter_op_takes_no_arg(&op_func);
    let is_select = matches!(col_type, "select" | "multi-select");

    prims.push(DatabasePrim::Quad {
        rect: panel_rect,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let py = panel_rect.y + 8.0;
    let title_inset = if ctx.ui_state.authoring.toolbar_from_settings {
        panels::push_back(ctx, panel_rect.x + 6.0, panel_rect.y + 4.0, prims, hits);
        34.0
    } else {
        let header_bottom = panel_chrome::render_panel_header(
            ctx,
            panel_rect,
            Key::EditorDatabaseFilterAddRule.t(ctx.locale),
            Some(DatabaseAuthoringHitKind::FilterPanelBack),
            true,
            prims,
            hits,
        );
        return render_filter_draft_body(
            ctx,
            view,
            panel_rect,
            header_bottom - 14.0,
            draft,
            col,
            col_id,
            col_name,
            col_type,
            op_label,
            needs_arg,
            is_select,
            prims,
            hits,
        );
    };
    prims.push(ctx.single_line_clipped(
        Key::EditorDatabaseFilterAddRule.t(ctx.locale),
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            600.0,
            ctx.palette.text_secondary,
        ),
        panel_rect.x + title_inset,
        py,
        panel_rect.w - title_inset - 10.0,
        18.0,
        InlineAlign::Left,
    ));
    render_filter_draft_body(
        ctx,
        view,
        panel_rect,
        py + 12.0,
        draft,
        col,
        col_id,
        col_name,
        col_type,
        op_label,
        needs_arg,
        is_select,
        prims,
        hits,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_filter_draft_body(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel_rect: FlowRect,
    mut py: f32,
    draft: &FilterDraftState,
    col: Option<&blocksuite_playground_doc::read::DatabaseColumn>,
    col_id: &str,
    col_name: &str,
    col_type: &str,
    op_label: &str,
    needs_arg: bool,
    is_select: bool,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<FlowRect> {
    py += 22.0;

    // Row 1: [Column v] [Operator v]
    let col_rect = FlowRect::new(panel_rect.x + 10.0, py, 120.0, 26.0);
    prims.push(DatabasePrim::Quad {
        rect: col_rect,
        fill: Some(ctx.palette.background_secondary),
        border: Some(ctx.palette.border),
        radius: 4.0,
        dashed: false,
    });
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(col_rect.x + 6.0, col_rect.y + 5.0, 16.0, 16.0),
        icon: IconPaint::named(column_icon_name(col_type)),
        color: ctx.palette.icon,
    });
    prims.push(ctx.single_line_clipped(
        col_name,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        ),
        col_rect.x + 26.0,
        col_rect.y,
        col_rect.w - 46.0,
        col_rect.h,
        InlineAlign::Left,
    ));
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(col_rect.right() - 16.0, col_rect.y + 7.0, 12.0, 12.0),
        icon: IconPaint::from_def(&ui_tokens::icons::ARROW_DOWN_SMALL),
        color: ctx.palette.text_secondary,
    });
    hits.push(DatabaseAuthoringHit {
        rect: col_rect,
        kind: DatabaseAuthoringHitKind::FilterDraftCycleColumn,
        scrolls_x: false,
    });

    let op_rect = FlowRect::new(col_rect.right() + 6.0, py, 164.0, 26.0);
    prims.push(DatabasePrim::Quad {
        rect: op_rect,
        fill: Some(ctx.palette.background_secondary),
        border: Some(ctx.palette.border),
        radius: 4.0,
        dashed: false,
    });
    prims.push(ctx.single_line_clipped(
        &op_label,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        ),
        op_rect.x + 8.0,
        op_rect.y,
        op_rect.w - 24.0,
        op_rect.h,
        InlineAlign::Left,
    ));
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(op_rect.right() - 16.0, op_rect.y + 7.0, 12.0, 12.0),
        icon: IconPaint::from_def(&ui_tokens::icons::ARROW_DOWN_SMALL),
        color: ctx.palette.text_secondary,
    });
    hits.push(DatabaseAuthoringHit {
        rect: op_rect,
        kind: DatabaseAuthoringHitKind::FilterDraftCycleOp,
        scrolls_x: false,
    });
    py += 32.0;

    // Optional Select/Multi-select option chips row.
    if is_select && needs_arg {
        let opts = col.map(|c| c.select_options()).unwrap_or_default();
        if !opts.is_empty() {
            let selected: Vec<&str> = draft
                .value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let mut cx = panel_rect.x + 10.0;
            let max_x = panel_rect.right() - 10.0;
            for opt in &opts {
                let active = selected.iter().any(|s| *s == opt.id || *s == opt.value);
                let (bg, ink) = resolve_tag_color(&opt.color, ctx.theme);
                let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
                let (_, layout) = ctx.truncate_text(&opt.value, style, 90.0, 22.0);
                let w = (layout.content_width().ceil() + 14.0).clamp(38.0, 96.0);
                if cx + w > max_x {
                    break;
                }
                let chip_rect = FlowRect::new(cx, py, w, 22.0);
                prims.push(DatabasePrim::Quad {
                    rect: chip_rect,
                    fill: Some(bg),
                    border: Some(if active {
                        ctx.palette.brand
                    } else {
                        ctx.palette.border
                    }),
                    radius: 4.0,
                    dashed: false,
                });
                prims.push(DatabasePrim::Text {
                    x: chip_rect.x + 7.0,
                    y: chip_rect.y,
                    layout,
                    clip: Some(FlowRect::new(
                        chip_rect.x + 4.0,
                        chip_rect.y,
                        (chip_rect.w - 8.0).max(1.0),
                        chip_rect.h,
                    )),
                });
                hits.push(DatabaseAuthoringHit {
                    rect: chip_rect,
                    kind: DatabaseAuthoringHitKind::FilterDraftToggleOption {
                        option_id: opt.id.clone(),
                    },
                    scrolls_x: false,
                });
                cx += w + 5.0;
            }
            py += 28.0;
        }
    }

    // Row 2: [Value input (when operator takes arg)] [Apply]
    let apply_w = 64.0;
    let mut input_rect_out = None;
    if needs_arg {
        let val_w = (panel_rect.w - 20.0 - apply_w - 6.0).max(80.0);
        let val_rect = FlowRect::new(panel_rect.x + 10.0, py, val_w, 26.0);
        prims.push(DatabasePrim::Quad {
            rect: val_rect,
            fill: Some(ctx.palette.background_secondary),
            border: Some(ctx.palette.brand),
            radius: 4.0,
            dashed: false,
        });
        if draft.value.is_empty() {
            let placeholder = if col_type == "date" {
                Key::EditorDatabaseFilterDatePlaceholder
            } else if is_select {
                Key::EditorDatabaseFilterOptionPlaceholder
            } else {
                Key::EditorDatabaseFilterValuePlaceholder
            };
            prims.push(ctx.single_line_clipped(
                placeholder.t(ctx.locale),
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    400.0,
                    ctx.palette.placeholder,
                ),
                val_rect.x + 7.0,
                val_rect.y,
                val_rect.w - 14.0,
                val_rect.h,
                InlineAlign::Left,
            ));
        }
        input_rect_out = Some(val_rect);
    }

    let apply_rect = FlowRect::new(panel_rect.right() - 10.0 - apply_w, py, apply_w, 26.0);
    prims.push(DatabasePrim::Quad {
        rect: apply_rect,
        fill: Some(ctx.palette.brand),
        border: None,
        radius: 4.0,
        dashed: false,
    });
    prims.push(ctx.single_line_clipped(
        Key::EditorCommonApply.t(ctx.locale),
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            600.0,
            ctx.palette.background,
        ),
        apply_rect.x,
        apply_rect.y,
        apply_rect.w,
        apply_rect.h,
        InlineAlign::Center,
    ));
    hits.push(DatabaseAuthoringHit {
        rect: apply_rect,
        kind: DatabaseAuthoringHitKind::FilterDraftApply,
        scrolls_x: false,
    });
    py += 32.0;

    // Existing filter rows inside panel.
    let existing = parse_filter_chips(
        view.filter.as_ref(),
        &ctx.data.columns,
        ctx.offset_at_ms,
        ctx.locale,
    );
    let _ = col_id;
    for chip in existing.iter().take(5) {
        let row_rect = FlowRect::new(panel_rect.x + 10.0, py, panel_rect.w - 20.0, 22.0);
        prims.push(ctx.single_line_clipped(
            &format!("• {}", chip.label),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                ctx.palette.text_primary,
            ),
            row_rect.x,
            row_rect.y,
            row_rect.w - 24.0,
            row_rect.h,
            InlineAlign::Left,
        ));
        let rm_rect = FlowRect::new(row_rect.right() - 20.0, row_rect.y, 20.0, 22.0);
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                rm_rect.x + (rm_rect.w - 14.0) * 0.5,
                rm_rect.y + (rm_rect.h - 14.0) * 0.5,
                14.0,
                14.0,
            ),
            icon: IconPaint::from_def(&ui_tokens::icons::CLOSE),
            color: ctx.palette.text_secondary,
        });
        hits.push(DatabaseAuthoringHit {
            rect: rm_rect,
            kind: DatabaseAuthoringHitKind::ToolbarRemoveFilter {
                index: chip.condition_index,
            },
            scrolls_x: false,
        });
        py += 24.0;
    }

    input_rect_out
}

/// The rows of a column list popover.
fn panel_row_count(data: &DatabaseData, view: &DatabaseView, panel: ActiveToolbarPanel) -> usize {
    let dates = || {
        data.columns
            .iter()
            .filter(|col| col.column_type == "date")
            .count()
    };
    match panel {
        ActiveToolbarPanel::NewView => 3,
        ActiveToolbarPanel::NewProperty => COLUMN_TYPES.len() - 1,
        ActiveToolbarPanel::Properties => {
            let title = implicit_title_property(data, view, Locale::En);
            settings_properties(data, view, title.as_ref()).len()
        }
        ActiveToolbarPanel::GroupBy => {
            group_by_candidates(data, view).count() + usize::from(removes_grouping(view))
        }
        ActiveToolbarPanel::CalendarStart => dates() + 1,
        ActiveToolbarPanel::CalendarEnd => dates() + 2,
        ActiveToolbarPanel::Sort => data.columns.len() + 1,
        _ => data.columns.len(),
    }
}

/// Vertical scroll limit for an open toolbar popover (`New sort`, `New filter`, `GroupBy`, `Properties`).
pub fn toolbar_panel_scroll_limit(
    data: &DatabaseData,
    ui_state: &DatabaseUiState,
    panel_height: f32,
) -> f32 {
    toolbar_panel_scroll_limit_at(data, ui_state, panel_height, 0)
}

/// Like [`toolbar_panel_scroll_limit`], passing the live `now_ms` clock so relative-date group
/// buckets in `GroupSettings` compute the exact same scroll limit as rendering.
pub fn toolbar_panel_scroll_limit_at(
    data: &DatabaseData,
    ui_state: &DatabaseUiState,
    panel_height: f32,
    now_ms: i64,
) -> f32 {
    let Some(panel) = ui_state.authoring.toolbar_panel else {
        return 0.0;
    };
    let Some(view) =
        super::column_ops::active_render_view(data, ui_state.active_view_id.as_deref())
    else {
        return 0.0;
    };
    match panel {
        ActiveToolbarPanel::Sort => {
            if parse_sort_rules(view.sort.as_ref()).is_empty()
                && ui_state.authoring.sort_step == SortPanelStep::AddSort
                && !ui_state.authoring.toolbar_from_settings
            {
                let h = sort_panel::new_sort_content_height(data, view, Locale::En);
                (h - panel_height).max(0.0)
            } else {
                match ui_state.authoring.sort_step {
                    SortPanelStep::AddSort | SortPanelStep::EditColumn { .. } => {
                        sort_panel::sort_submenu_content_height(
                            ui_state.authoring.sort_step,
                            view,
                            data,
                            Locale::En,
                        )
                        .map_or(0.0, |(_, h)| {
                            (h - h.min(sort_panel::SORT_PANEL_MAX_H)).max(0.0)
                        })
                    }
                    SortPanelStep::Root => {
                        let h = sort_panel::sort_root_content_height(data, view, Locale::En);
                        (h - panel_height).max(0.0)
                    }
                    SortPanelStep::EditOrder { .. } => 0.0,
                }
            }
        }
        ActiveToolbarPanel::Filter => {
            if let FilterPanelStep::NewFilter { target_group } = ui_state.authoring.filter_step {
                let vars = resolve_view_variables(data, view, Locale::En);
                let footer_h = if target_group.is_none() {
                    9.0 + super::row_ops::ROW_MENU_ITEM_H
                } else {
                    0.0
                };
                let h = 38.0 + vars.len() as f32 * super::row_ops::ROW_MENU_ITEM_H + footer_h;
                (h - panel_height).max(0.0)
            } else {
                0.0
            }
        }
        ActiveToolbarPanel::GroupSettings => group_panel::group_settings_scroll_limit(
            data,
            view,
            now_ms,
            &ui_state.search_query,
            panel_height,
        ),
        _ => (36.0 + 28.0 * panel_row_count(data, view, panel) as f32 - panel_height).max(0.0),
    }
}
