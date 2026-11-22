//! Database toolbar triggers and active rule chips.

use std::rc::Rc;

use blocksuite_playground_doc::read::{DatabaseView, DatabaseViewMode};
use serde_json::Value as JsonValue;
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineLayout, InlineStyle},
    i18n::{self, Key},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::json_ops::{filter_conditions, sort_rule_entries};
use super::new_record;
use super::{
    ActiveToolbarPanel, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim,
    DatabaseUiState, DatabaseViewAction, DbRenderCtx, InlineAxis, parse_filter_chips,
    parse_sort_rules,
};

const INLINE_SEARCH_W: f32 = 138.0;

fn toolbar_buttons(
    view: &DatabaseView,
    filter_count: usize,
    sort_count: usize,
    search_expanded: bool,
) -> impl Iterator<
    Item = (
        Option<ActiveToolbarPanel>,
        bool,
        bool,
        DatabaseAuthoringHitKind,
    ),
> {
    use ActiveToolbarPanel as Panel;
    use DatabaseAuthoringHitKind as Hit;
    let calendar = view.mode == DatabaseViewMode::Calendar;
    [
        (
            Some(Panel::Filter),
            false,
            filter_count > 0,
            Hit::ToolbarToggleFilter,
        ),
        (
            Some(Panel::Sort),
            false,
            sort_count > 0,
            Hit::ToolbarToggleSort,
        ),
        (
            None,
            search_expanded,
            false,
            Hit::View(DatabaseViewAction::ToggleSearch),
        ),
        (
            Some(Panel::ViewOptions),
            false,
            false,
            Hit::View(DatabaseViewAction::ToggleViewOptions),
        ),
    ]
    .into_iter()
    .filter(move |(panel, ..)| *panel != Some(Panel::Sort) || !calendar)
}

fn toolbar_icon(panel: Option<ActiveToolbarPanel>) -> &'static icons::IconDef {
    match panel {
        Some(ActiveToolbarPanel::Filter) => &icons::FILTER,
        Some(ActiveToolbarPanel::Sort) => &icons::SORT,
        None => &icons::SEARCH,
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
                && !s.authoring.search_open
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
                Some(ActiveToolbarPanel::Filter),
                "toolbar.filter",
                Key::EditorCommonFilter,
            ),
            Self::ToolbarToggleSort => (
                Some(ActiveToolbarPanel::Sort),
                "toolbar.sort",
                Key::EditorCommonSort,
            ),
            Self::View(DatabaseViewAction::ToggleSearch) => {
                (None, "toolbar.search", Key::EditorDatabaseSearchPlaceholder)
            }
            Self::View(DatabaseViewAction::ToggleViewOptions) => (
                Some(ActiveToolbarPanel::ViewOptions),
                "toolbar.view_settings",
                Key::EditorDatabaseViewSettingsTitle,
            ),
            Self::ToolbarNewRecord => {
                return Some((
                    &icons::PLUS,
                    "toolbar.new_record",
                    Key::EditorDatabaseToolbarNewRecord,
                ));
            }
            _ => return None,
        };
        Some((toolbar_icon(panel), suffix, label))
    }
}

/// Render right-aligned borderless `Filter`, `Sort`, `Search`, and view settings triggers on the same horizontal
/// toolbar row as the desktop view-switcher tabs (`databaseToolbarRowStyles`), and `New Record`
/// after them when the database is `writable`.
///
/// Returns `(total_width_used, active_panel_trigger_anchor)`.
#[allow(clippy::too_many_arguments)]
pub(in crate::database) fn render_inline_toolbar_triggers(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    row_y: f32,
    row_h: f32,
    strip_right: f32,
    writable: bool,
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
    let search_expanded = auth.search_open || !ctx.ui_state.search_query.is_empty();
    let buttons = toolbar_buttons(view, filter_chips.len(), sort_rules.len(), search_expanded);
    let mut measured = Vec::with_capacity(4);
    let mut total_w = 0.0_f32;
    for (idx, (panel_kind, is_inline_search, is_active_rule, hit_kind)) in
        buttons.into_iter().enumerate()
    {
        let is_open = panel_kind.is_some() && active_panel == panel_kind;
        let ink = if is_open || is_active_rule {
            ctx.palette.brand
        } else {
            ctx.palette.text_secondary
        };
        let tool = if is_inline_search {
            ToolFace::InlineSearch {
                open: auth.search_open,
                query: &ctx.ui_state.search_query,
            }
        } else {
            ToolFace::Icon(toolbar_icon(panel_kind))
        };
        let btn_w = tool.width();
        if idx > 0 {
            total_w += gap;
        }
        total_w += btn_w;
        measured.push((is_open, is_active_rule, hit_kind, tool, btn_w, ink));
    }
    if writable {
        let tool = ToolFace::NewRecord(new_record::label(ctx, row_h));
        let btn_w = tool.width();
        total_w += gap + btn_w;
        let hit = DatabaseAuthoringHitKind::ToolbarNewRecord;
        measured.push((false, false, hit, tool, btn_w, ctx.palette.icon));
    }

    let mut cursor = (strip_right - total_w).max(8.0);
    let mut panel_anchor = None;
    for (is_open, is_active_rule, hit_kind, tool, btn_w, ink) in measured {
        let (y, h) = match tool {
            ToolFace::NewRecord(_) => (row_y, row_h),
            _ => (btn_y, btn_h),
        };
        let rect = axis.map_rect(FlowRect::new(cursor, y, btn_w, h));
        emit_toolbar_item(
            ctx,
            rect,
            is_open,
            is_active_rule,
            ink,
            hover_only,
            tool,
            hit_kind,
            prims,
            authoring_hits,
        );
        if is_open {
            panel_anchor = Some(rect);
        }
        cursor += btn_w + gap;
    }

    (total_w, panel_anchor)
}

const TOOL_ICON: f32 = 16.0;
/// `0.27.5` data-view tool buttons are a 16 px icon in 6 px padding.
const TOOL_ICON_BUTTON: f32 = TOOL_ICON + 12.0;

enum ToolFace<'a> {
    Icon(&'static icons::IconDef),
    InlineSearch { open: bool, query: &'a str },
    NewRecord(Rc<InlineLayout>),
}

impl ToolFace<'_> {
    fn width(&self) -> f32 {
        match self {
            Self::Icon(_) => TOOL_ICON_BUTTON,
            Self::InlineSearch { .. } => INLINE_SEARCH_W,
            Self::NewRecord(label) => new_record::width(label),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_toolbar_item(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    is_open: bool,
    is_active_rule: bool,
    ink: ui::Hsla,
    hover_only: bool,
    tool: ToolFace<'_>,
    hit_kind: DatabaseAuthoringHitKind,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    match tool {
        ToolFace::NewRecord(label) => {
            if !hover_only {
                new_record::paint(ctx, rect, label, ink, prims);
            }
            authoring_hits.push(DatabaseAuthoringHit {
                rect,
                kind: hit_kind,
                scrolls_x: false,
            });
        }
        ToolFace::Icon(icon) => {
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
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(
                        rect.x + (rect.w - TOOL_ICON) * 0.5,
                        rect.y + (rect.h - TOOL_ICON) * 0.5,
                        TOOL_ICON,
                        TOOL_ICON,
                    ),
                    icon: IconPaint::from_def(icon),
                    color: ink,
                });
            }
            authoring_hits.push(DatabaseAuthoringHit {
                rect,
                kind: hit_kind,
                scrolls_x: false,
            });
        }
        ToolFace::InlineSearch { open, query } => {
            let rtl = ctx.direction.is_rtl();
            let clear_sz = 20.0;
            let icon_sz = 14.0;
            let icon_x = if rtl {
                rect.right() - 6.0 - icon_sz
            } else {
                rect.x + 6.0
            };
            let clear_rect = if rtl {
                FlowRect::new(
                    rect.x + 2.0,
                    rect.y + (rect.h - clear_sz) * 0.5,
                    clear_sz,
                    clear_sz,
                )
            } else {
                FlowRect::new(
                    rect.right() - clear_sz - 2.0,
                    rect.y + (rect.h - clear_sz) * 0.5,
                    clear_sz,
                    clear_sz,
                )
            };
            let input_rect = if rtl {
                FlowRect::new(
                    clear_rect.right(),
                    rect.y,
                    (icon_x - clear_rect.right() + 2.0).max(1.0),
                    rect.h,
                )
            } else {
                FlowRect::new(
                    rect.x + 18.0,
                    rect.y,
                    (clear_rect.x - (rect.x + 18.0)).max(1.0),
                    rect.h,
                )
            };
            if !hover_only {
                prims.push(DatabasePrim::Quad {
                    rect,
                    fill: Some(ctx.palette.hover),
                    border: Some(if open {
                        ctx.palette.brand
                    } else {
                        ctx.inside_border()
                    }),
                    radius: 4.0,
                    dashed: false,
                });
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(
                        icon_x,
                        rect.y + (rect.h - icon_sz) * 0.5,
                        icon_sz,
                        icon_sz,
                    ),
                    icon: IconPaint::from_def(&icons::SEARCH),
                    color: if open || !query.is_empty() {
                        ctx.palette.icon
                    } else {
                        ctx.palette.text_secondary
                    },
                });
                if query.is_empty() {
                    let ph_style = InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px + 1.0,
                        400.0,
                        ctx.palette.placeholder,
                    );
                    let (_, layout) = ctx.truncate_text(
                        Key::EditorDatabaseSearchPlaceholder.t(ctx.locale),
                        ph_style,
                        (input_rect.w - 10.0).max(1.0),
                        input_rect.h,
                    );
                    prims.push(DatabasePrim::Text {
                        x: input_rect.x + 8.0,
                        y: input_rect.y,
                        layout,
                        clip: Some(input_rect),
                    });
                } else if !open {
                    let q_style = InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px + 1.0,
                        400.0,
                        ctx.palette.text_primary,
                    );
                    let (_, layout) = ctx.truncate_text(
                        query,
                        q_style,
                        (input_rect.w - 10.0).max(1.0),
                        input_rect.h,
                    );
                    prims.push(DatabasePrim::Text {
                        x: input_rect.x + 8.0,
                        y: input_rect.y,
                        layout,
                        clip: Some(input_rect),
                    });
                }
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(
                        clear_rect.x + (clear_rect.w - 12.0) * 0.5,
                        clear_rect.y + (clear_rect.h - 12.0) * 0.5,
                        12.0,
                        12.0,
                    ),
                    icon: IconPaint::from_def(&icons::CLOSE),
                    color: ctx.palette.text_secondary,
                });
            }
            authoring_hits.push(DatabaseAuthoringHit {
                rect: input_rect,
                kind: DatabaseAuthoringHitKind::ToolbarSearchInput,
                scrolls_x: false,
            });
            authoring_hits.push(DatabaseAuthoringHit {
                rect: clear_rect,
                kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::ClearSearch),
                scrolls_x: false,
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

    let root_conditions = filter_conditions(view.filter.as_ref());
    for chip in &filter_chips {
        let is_group = root_conditions
            .get(chip.condition_index)
            .and_then(|c| c.get("type"))
            .and_then(JsonValue::as_str)
            == Some("group");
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
        if is_group {
            authoring_hits.push(DatabaseAuthoringHit {
                rect: FlowRect::new(rect.x, rect.y, (rect.w - 22.0).max(1.0), rect.h),
                kind: DatabaseAuthoringHitKind::ToolbarOpenFilterGroup {
                    index: chip.condition_index,
                },
                scrolls_x: false,
            });
        }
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
            rect: rm_rect,
            kind: DatabaseAuthoringHitKind::ToolbarRemoveFilter {
                index: chip.condition_index,
            },
            scrolls_x: false,
        });
        cursor += chip_w + gap;
    }

    if !filter_chips.is_empty() && !ctx.mobile_readonly {
        let add_label = Key::EditorDatabaseFilterAddFilter.t(ctx.locale);
        let style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_secondary,
        );
        let (_, layout) = ctx.truncate_text(add_label, style, 110.0, btn_h);
        let add_w = (layout.content_width().ceil() + 30.0).clamp(76.0, 136.0);
        if cursor + add_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, add_w, btn_h));
        prims.push(DatabasePrim::Quad {
            rect,
            fill: None,
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(rect.x + 6.0, rect.y + 5.0, 14.0, 14.0),
            icon: IconPaint::from_def(&icons::PLUS),
            color: ctx.palette.text_secondary,
        });
        prims.push(DatabasePrim::Text {
            x: rect.x + 22.0,
            y: rect.y,
            layout,
            clip: Some(FlowRect::new(
                rect.x + 20.0,
                rect.y,
                (rect.w - 24.0).max(1.0),
                btn_h,
            )),
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::ToolbarAddFilter,
            scrolls_x: false,
        });
        cursor += add_w + gap;
    }

    if !sort_rules.is_empty() {
        let sort_label = if sort_rules.len() == 1 {
            Key::EditorDatabaseSortCountOne.t(ctx.locale).to_string()
        } else {
            i18n::editor_database_sort_count_many(ctx.locale, &sort_rules.len())
        };
        let style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        );
        let (_, layout) = ctx.truncate_text(&sort_label, style, 120.0, btn_h);
        let pill_w = (layout.content_width().ceil() + 34.0).clamp(66.0, 140.0);
        if cursor + pill_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, pill_w, btn_h));
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(chip_bg),
            border: Some(chip_border),
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(rect.x + 6.0, rect.y + 5.0, 14.0, 14.0),
            icon: IconPaint::from_def(&icons::SORT),
            color: ctx.palette.icon,
        });
        prims.push(DatabasePrim::Text {
            x: rect.x + 24.0,
            y: rect.y,
            layout,
            clip: Some(FlowRect::new(
                rect.x + 22.0,
                rect.y,
                (rect.w - 26.0).max(1.0),
                btn_h,
            )),
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::ToolbarOpenSortRoot,
            scrolls_x: false,
        });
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
    writable: bool,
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
    let search_expanded = auth.search_open || !ctx.ui_state.search_query.is_empty();
    let buttons = toolbar_buttons(view, filter_chips.len(), sort_rules.len(), search_expanded);
    let new_record = (writable && !ctx.form_factor.is_touch_form_factor()).then(|| {
        (
            None,
            false,
            false,
            DatabaseAuthoringHitKind::ToolbarNewRecord,
        )
    });
    for (panel_kind, is_inline_search, is_active_rule, hit_kind) in buttons.chain(new_record) {
        let is_open = panel_kind.is_some() && active_panel == panel_kind;
        let ink = if is_open || is_active_rule {
            ctx.palette.brand
        } else if hit_kind == DatabaseAuthoringHitKind::ToolbarNewRecord {
            ctx.palette.icon
        } else {
            ctx.palette.text_secondary
        };
        let tool = if hit_kind == DatabaseAuthoringHitKind::ToolbarNewRecord {
            ToolFace::NewRecord(new_record::label(ctx, btn_h))
        } else if is_inline_search {
            ToolFace::InlineSearch {
                open: auth.search_open,
                query: &ctx.ui_state.search_query,
            }
        } else {
            ToolFace::Icon(toolbar_icon(panel_kind))
        };
        let btn_w = tool.width();
        if cursor + btn_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, btn_w, btn_h));
        emit_toolbar_item(
            ctx,
            rect,
            is_open,
            is_active_rule,
            ink,
            hover_only,
            tool,
            hit_kind,
            prims,
            authoring_hits,
        );
        if is_open {
            panel_anchor = Some(rect);
        }
        cursor += btn_w + gap;
    }

    let next_y = render_active_rule_chips(ctx, view, y + btn_h + 6.0, prims, authoring_hits);
    (next_y, panel_anchor)
}
