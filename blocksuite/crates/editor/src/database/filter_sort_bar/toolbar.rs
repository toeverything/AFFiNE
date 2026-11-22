//! Database toolbar triggers and active rule chips.

use std::rc::Rc;

use blocksuite_playground_doc::read::{DatabaseView, DatabaseViewMode};
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineLayout, InlineStyle},
    i18n,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    ActiveToolbarPanel, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim,
    DatabaseUiState, DatabaseViewAction, DbRenderCtx, InlineAxis, parse_filter_chips,
    parse_sort_rules,
};
use super::{
    json_ops::{filter_conditions, sort_rule_entries},
    panels::column_name_for,
};

fn toolbar_buttons(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    filter_count: usize,
    sort_count: usize,
    show_rule_counts: bool,
) -> impl Iterator<
    Item = (
        ActiveToolbarPanel,
        Option<String>,
        bool,
        DatabaseAuthoringHitKind,
    ),
> {
    use ActiveToolbarPanel as Panel;
    use DatabaseAuthoringHitKind as Hit;
    let calendar = view.mode == DatabaseViewMode::Calendar;
    let query = ctx.ui_state.search_query.trim();
    let locale = ctx.locale;
    [
        (
            Panel::Filter,
            (show_rule_counts && filter_count > 0)
                .then(|| i18n::editor_database_toolbar_filter_count(locale, &filter_count)),
            filter_count > 0,
            Hit::ToolbarToggleFilter,
        ),
        (
            Panel::Sort,
            (show_rule_counts && sort_count > 0)
                .then(|| i18n::editor_database_toolbar_sort_count(locale, &sort_count)),
            sort_count > 0,
            Hit::ToolbarToggleSort,
        ),
        (
            Panel::Search,
            (!query.is_empty()).then(|| i18n::editor_database_toolbar_search_query(locale, &query)),
            !query.is_empty(),
            Hit::View(DatabaseViewAction::ToggleSearch),
        ),
        (
            Panel::ViewOptions,
            None,
            false,
            Hit::View(DatabaseViewAction::ToggleViewOptions),
        ),
    ]
    .into_iter()
    .filter(move |(panel, ..)| *panel != Panel::Sort || !calendar)
}

fn toolbar_icon(panel: ActiveToolbarPanel) -> &'static icons::IconDef {
    match panel {
        ActiveToolbarPanel::Filter => &icons::FILTER,
        ActiveToolbarPanel::Sort => &icons::SORT,
        ActiveToolbarPanel::Search => &icons::SEARCH,
        _ => &icons::MORE_HORIZONTAL,
    }
}

/// Whether the desktop view tools need hover to show. Once a native tool opens, its
/// anchor remains available for the panel, including when the pointer is over the panel.
pub fn desktop_view_tools_hover_only(
    mode: &DatabaseViewMode,
    state: Option<&DatabaseUiState>,
) -> bool {
    matches!(mode, DatabaseViewMode::Table | DatabaseViewMode::Kanban)
        && state.is_none_or(|s| {
            s.search_query.is_empty()
                && s.authoring.toolbar_panel.is_none()
                && !s.authoring.toolbar_from_settings
                && !s.authoring.view_menu.as_ref().is_some_and(|m| m.settings)
        })
}

pub fn view_toolbar_active_rules(view: &DatabaseView) -> (bool, bool) {
    (
        !filter_conditions(view.filter.as_ref()).is_empty(),
        sort_rule_entries(view.sort.as_ref()).next().is_some(),
    )
}

impl DatabaseAuthoringHitKind {
    /// The icon, snapshot suffix and label of a view toolbar button.
    pub fn view_tool_icon(&self) -> Option<(&'static icons::IconDef, &'static str, i18n::Key)> {
        use i18n::Key;
        let (panel, suffix, label) = match self {
            Self::ToolbarToggleFilter => (
                ActiveToolbarPanel::Filter,
                "toolbar.filter",
                Key::EditorCommonFilter,
            ),
            Self::ToolbarToggleSort => (
                ActiveToolbarPanel::Sort,
                "toolbar.sort",
                Key::EditorCommonSort,
            ),
            Self::View(DatabaseViewAction::ToggleSearch) => (
                ActiveToolbarPanel::Search,
                "toolbar.search",
                Key::EditorDatabaseSearchPlaceholder,
            ),
            Self::View(DatabaseViewAction::ToggleViewOptions) => (
                ActiveToolbarPanel::ViewOptions,
                "toolbar.view_settings",
                Key::EditorDatabaseViewSettingsTitle,
            ),
            _ => return None,
        };
        Some((toolbar_icon(panel), suffix, label))
    }
}

/// Render right-aligned borderless `Filter`, `Sort`, `Search`, and view settings triggers on the same horizontal
/// toolbar row as the desktop view-switcher tabs (`databaseToolbarRowStyles`).
///
/// Returns `(total_width_used, active_panel_trigger_anchor)`.
pub(in crate::database) fn render_inline_toolbar_triggers(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    row_y: f32,
    row_h: f32,
    strip_right: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> (f32, Option<FlowRect>) {
    if ctx.mobile_readonly {
        return (0.0, None);
    }
    let filter_chips = parse_filter_chips(
        view.filter.as_ref(),
        &ctx.data.columns,
        ctx.offset_at_ms,
        ctx.locale,
    );
    let sort_rules = parse_sort_rules(view.sort.as_ref());
    let auth = &ctx.ui_state.authoring;
    let active_panel = if auth.view_menu.as_ref().is_some_and(|menu| menu.settings)
        || auth.toolbar_from_settings
    {
        Some(ActiveToolbarPanel::ViewOptions)
    } else {
        auth.toolbar_panel
    };
    let axis = InlineAxis::new(ctx.direction, ctx.width);
    let btn_h = 26.0_f32.min(row_h);
    let btn_y = row_y + (row_h - btn_h) * 0.5;
    let gap = 4.0_f32;

    let hover_only = desktop_view_tools_hover_only(&view.mode, Some(ctx.ui_state));
    let buttons = toolbar_buttons(
        ctx,
        view,
        filter_chips.len(),
        sort_rules.len(),
        view.mode == DatabaseViewMode::Calendar,
    );
    let mut measured = Vec::with_capacity(4);
    let mut total_w = 0.0_f32;
    for (idx, (panel_kind, label, is_active_rule, hit_kind)) in buttons.into_iter().enumerate() {
        let is_open = active_panel == Some(panel_kind);
        let ink = if is_open || is_active_rule {
            ctx.palette.brand
        } else {
            ctx.palette.text_secondary
        };
        let label = label.map(|label| {
            let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, ink);
            ctx.truncate_text(&label, style, 150.0, btn_h).1
        });
        let tool = ToolFace {
            icon: toolbar_icon(panel_kind),
            label,
        };
        let btn_w = tool.width();
        if idx > 0 {
            total_w += gap;
        }
        total_w += btn_w;
        measured.push((is_open, is_active_rule, hit_kind, tool, btn_w, ink));
    }

    let mut cursor = (strip_right - total_w).max(8.0);
    let mut panel_anchor = None;
    for (is_open, is_active_rule, hit_kind, tool, btn_w, ink) in measured {
        let rect = axis.map_rect(FlowRect::new(cursor, btn_y, btn_w, btn_h));
        let fill = if is_open {
            Some(ctx.palette.brand.opacity(0.14))
        } else if is_active_rule {
            Some(ctx.palette.brand.opacity(0.08))
        } else {
            None
        };
        if !hover_only {
            if fill.is_some() {
                prims.push(DatabasePrim::Quad {
                    rect,
                    fill,
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            tool.paint(rect, ink, prims);
        }
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: hit_kind,
            scrolls_x: false,
        });
        if is_open {
            panel_anchor = Some(rect);
        }
        cursor += btn_w + gap;
    }

    (total_w, panel_anchor)
}

const TOOL_ICON: f32 = 16.0;
const TOOL_ICON_GAP: f32 = 4.0;
/// `0.27.5` data-view tool buttons are a 16 px icon in 6 px padding.
const TOOL_ICON_BUTTON: f32 = TOOL_ICON + 12.0;

/// Idle controls show their icon. Active rules and search queries also show a label.
struct ToolFace {
    icon: &'static icons::IconDef,
    label: Option<Rc<InlineLayout>>,
}

impl ToolFace {
    fn width(&self) -> f32 {
        let icon_w = TOOL_ICON + TOOL_ICON_GAP;
        match &self.label {
            Some(label) => {
                (label.content_width().ceil() + 14.0 + icon_w).clamp(44.0, 160.0 + icon_w)
            }
            None => TOOL_ICON_BUTTON,
        }
    }

    fn paint(self, rect: FlowRect, ink: ui::Hsla, prims: &mut Vec<DatabasePrim>) {
        let icon_x = if self.label.is_some() {
            rect.x + 7.0
        } else {
            rect.x + (rect.w - TOOL_ICON) * 0.5
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                icon_x,
                rect.y + (rect.h - TOOL_ICON) * 0.5,
                TOOL_ICON,
                TOOL_ICON,
            ),
            icon: IconPaint::from_def(self.icon),
            color: ink,
        });
        let text_x = rect.x + 7.0 + TOOL_ICON + TOOL_ICON_GAP;
        if let Some(layout) = self.label {
            prims.push(DatabasePrim::Text {
                x: text_x,
                y: rect.y,
                layout,
                clip: Some(FlowRect::new(
                    rect.x + 3.0,
                    rect.y,
                    (rect.w - 6.0).max(1.0),
                    rect.h,
                )),
            });
        }
    }
}

/// Render active Filter / Sort rule chips below the toolbar row when at least one rule exists.
/// Returns `start_y` unchanged when there are no active rules.
pub(in crate::database) fn render_active_rule_chips(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    start_y: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> f32 {
    if ctx.mobile_readonly {
        return start_y;
    }
    let filter_chips = parse_filter_chips(
        view.filter.as_ref(),
        &ctx.data.columns,
        ctx.offset_at_ms,
        ctx.locale,
    );
    let sort_rules = parse_sort_rules(view.sort.as_ref());
    if filter_chips.is_empty() && sort_rules.is_empty() {
        return start_y;
    }
    let strip_left = 8.0_f32;
    let strip_right = (ctx.width - 8.0).max(strip_left + 1.0);
    let axis = InlineAxis::new(ctx.direction, ctx.width);
    let btn_h = 24.0_f32;
    let gap = 6.0_f32;
    let mut cursor = strip_left;
    let mut y = start_y;
    let chip_bg = ctx
        .theme
        .css_var("--affine-hover-color-filled")
        .unwrap_or(ctx.palette.hover);
    let chip_border = ctx.palette.border.opacity(0.65);

    for chip in &filter_chips {
        let style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        );
        let (_, layout) = ctx.truncate_text(&chip.label, style, 166.0, btn_h);
        let chip_w = (layout.content_width().ceil() + 34.0).clamp(68.0, 200.0);
        if cursor + chip_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, chip_w, btn_h));
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(chip_bg),
            border: Some(chip_border),
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: rect.x + 8.0,
            y: rect.y,
            layout,
            clip: Some(FlowRect::new(
                rect.x + 4.0,
                rect.y,
                (rect.w - 26.0).max(1.0),
                btn_h,
            )),
        });
        let rm_rect = FlowRect::new(rect.right() - 20.0, rect.y + 2.0, 18.0, 20.0);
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
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::ToolbarRemoveFilter {
                index: chip.condition_index,
            },
            scrolls_x: false,
        });
        cursor += chip_w + gap;
    }

    for (idx, rule) in sort_rules.iter().enumerate() {
        let col_name = column_name_for(&ctx.data.columns, &rule.column_id, ctx.locale);
        let icon = if rule.desc {
            &icons::SORT_DOWN
        } else {
            &icons::SORT_UP
        };
        let style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        );
        let (_, layout) = ctx.truncate_text(col_name, style, 124.0, btn_h);
        let chip_w = (layout.content_width().ceil() + 50.0).clamp(72.0, 180.0);
        if cursor + chip_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, chip_w, btn_h));
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(chip_bg),
            border: Some(chip_border),
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(rect.x + 6.0, rect.y + 4.0, 16.0, 16.0),
            icon: IconPaint::from_def(icon),
            color: ctx.palette.icon,
        });
        prims.push(DatabasePrim::Text {
            x: rect.x + 26.0,
            y: rect.y,
            layout,
            clip: Some(FlowRect::new(
                rect.x + 26.0,
                rect.y,
                (rect.w - 48.0).max(1.0),
                btn_h,
            )),
        });
        let rm_rect = FlowRect::new(rect.right() - 20.0, rect.y + 2.0, 18.0, 20.0);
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
        authoring_hits.push(DatabaseAuthoringHit {
            rect: FlowRect::new(rect.x, rect.y, (rect.w - 22.0).max(1.0), rect.h),
            kind: DatabaseAuthoringHitKind::ToolbarToggleSortDir { index: idx },
            scrolls_x: false,
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect: rm_rect,
            kind: DatabaseAuthoringHitKind::ToolbarRemoveSort { index: idx },
            scrolls_x: false,
        });
        cursor += chip_w + gap;
    }

    y + btn_h + 6.0
}

/// Render the touch/narrow-viewport view control bar (tools and active chips)
/// on its own wrapping row below the horizontally scrollable view-switcher tab strip.
///
/// Returns `(next_y, active_panel_trigger_anchor)`.
#[allow(clippy::too_many_arguments)]
pub(in crate::database) fn render_view_toolbar(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    start_y: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> (f32, Option<FlowRect>) {
    if ctx.mobile_readonly {
        return (start_y, None);
    }

    let filter_chips = parse_filter_chips(
        view.filter.as_ref(),
        &ctx.data.columns,
        ctx.offset_at_ms,
        ctx.locale,
    );
    let sort_rules = parse_sort_rules(view.sort.as_ref());
    let auth = &ctx.ui_state.authoring;
    let active_panel = if auth.view_menu.as_ref().is_some_and(|menu| menu.settings)
        || auth.toolbar_from_settings
    {
        Some(ActiveToolbarPanel::ViewOptions)
    } else {
        auth.toolbar_panel
    };

    let strip_left = 8.0_f32;
    let strip_right = (ctx.width - 8.0).max(strip_left + 1.0);
    let axis = InlineAxis::new(ctx.direction, ctx.width);
    let btn_h = 26.0_f32;
    let gap = 4.0_f32;
    let mut cursor = strip_left;
    let mut y = start_y;
    let mut panel_anchor = None;

    let hover_only = !ctx.form_factor.is_touch_form_factor()
        && desktop_view_tools_hover_only(&view.mode, Some(ctx.ui_state));
    let buttons = toolbar_buttons(
        ctx,
        view,
        filter_chips.len(),
        sort_rules.len(),
        ctx.form_factor.is_touch_form_factor() || view.mode == DatabaseViewMode::Calendar,
    );
    for (panel_kind, label, is_active_rule, hit_kind) in buttons {
        let is_open = active_panel == Some(panel_kind);
        let ink = if is_open || is_active_rule {
            ctx.palette.brand
        } else {
            ctx.palette.text_secondary
        };
        let label = label.map(|label| {
            let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
            ctx.truncate_text(&label, style, 150.0, btn_h).1
        });
        let tool = ToolFace {
            icon: toolbar_icon(panel_kind),
            label,
        };
        let btn_w = tool.width();
        if cursor + btn_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, btn_w, btn_h));
        let fill = if is_open {
            Some(ctx.palette.brand.opacity(0.14))
        } else if is_active_rule {
            Some(ctx.palette.brand.opacity(0.08))
        } else {
            None
        };
        if !hover_only {
            if fill.is_some() {
                prims.push(DatabasePrim::Quad {
                    rect,
                    fill,
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            tool.paint(rect, ink, prims);
        }
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: hit_kind,
            scrolls_x: false,
        });
        if is_open {
            panel_anchor = Some(rect);
        }
        cursor += btn_w + gap;
    }

    let next_y = render_active_rule_chips(ctx, view, y + btn_h + 6.0, prims, authoring_hits);
    (next_y, panel_anchor)
}
