//! Screen-space overlay popover layout for `affine:database` (`ColumnMenu`, `SelectPicker`,
//! and `ToolbarPanel`), placed via [`crate::overlays::place_popover`] so opening any popover
//! never shifts document flow or changes `affine:database` block height.

use std::{borrow::Cow, collections::BTreeMap};

use blocksuite_playground_doc::read::DatabaseData;
use ui::{Direction, Pixels, Point, Window};

use crate::{
    block_flow::{FlowRect, FormFactor, InlineStyle},
    i18n::{Key, Locale},
    overlays::{Placement, place_popover},
    theme::{FONT_SANS, IconPaint, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    ActiveToolbarPanel, DatabaseUiState, add_group,
    authoring::{DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    calculate, column_ops, date_picker, filter_search_and_sort_view_rows, filter_sort_bar,
    popover_snapshots::{PopoverScope, push_popover_snapshots, toolbar_panel_scope},
    render::{DatabasePrim, DbRenderCtx},
    row_ops::{ROW_MENU_ITEM_H, ROW_MENU_PAD, RowMenuState, push_menu_item},
    select_popover,
    view_tabs::tab_label_for,
};

/// Semantic snapshot entry for a child control inside a database popover.
#[derive(Clone, Debug, Default)]
pub struct DatabasePopoverSnapshotNode {
    pub suffix: String,
    pub rect: FlowRect,
    pub text: Option<String>,
    pub focused: bool,
    /// Semantic states for the harness (`disabled`, `selected`, `submenu`, `expanded`).
    pub states: Vec<(&'static str, ui_kit::SnapshotState)>,
}

/// Screen-space geometry, paint primitives, and hit targets for an active database popover.
#[derive(Clone)]
pub struct DatabasePopoverOverlay {
    /// Outer popover card bounds in screen space.
    pub bounds: FlowRect,
    /// Optional floating submenu bounds in screen space (e.g. column type submenu).
    pub submenu_bounds: Option<FlowRect>,
    submenu_hit_start: usize,
    pub move_to_scroll_limit: f32,
    pub row_move_to_inline: bool,
    /// Maximum vertical scroll offset of an open `Select` / `Multi-select` picker.
    pub select_scroll_limit: f32,
    /// Visible list viewport height of an open `Select` / `Multi-select` picker.
    pub select_list_h: f32,
    /// Number of filtered existing options in an open `Select` / `Multi-select` picker.
    pub select_filtered_len: usize,
    select_hit_nav_indices: Vec<(usize, usize)>,
    /// Paint primitives in screen space (absolute window coordinates).
    pub prims: Vec<DatabasePrim>,
    /// Interactive hit targets in screen space.
    pub hits: Vec<DatabaseAuthoringHit>,
    /// Semantic snapshot nodes for child controls inside the popover.
    pub snapshots: Vec<DatabasePopoverSnapshotNode>,
    /// Screen-space rect of the popover's active text field (column rename, select filter, or
    /// filter value input), used by `InlineBoxPaint` for live caret/selection/IME rendering.
    pub text_input_rect: Option<FlowRect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverTarget {
    Item(usize),
    Input,
    Background,
}

impl DatabasePopoverOverlay {
    /// Pick only within the topmost panel under the pointer, including its padding.
    pub fn target_at(&self, x: f32, y: f32) -> Option<PopoverTarget> {
        let submenu = self.submenu_bounds.is_some_and(|rect| rect.contains(x, y));
        if !submenu && !self.bounds.contains(x, y) {
            return None;
        }
        let range = if submenu {
            self.submenu_hit_start..self.hits.len()
        } else {
            0..self.submenu_hit_start
        };
        if let Some(index) = range.rev().find(|&i| self.hits[i].rect.contains(x, y)) {
            return Some(PopoverTarget::Item(index));
        }
        if !submenu && self.text_input_rect.is_some_and(|rect| rect.contains(x, y)) {
            return Some(PopoverTarget::Input);
        }
        Some(PopoverTarget::Background)
    }

    /// Whether `(x, y)` in screen coordinates falls inside this popover or its open submenu.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.bounds.contains(x, y) || self.submenu_bounds.is_some_and(|r| r.contains(x, y))
    }

    /// Navigation index in an open `Select` / `Multi-select` picker corresponding to `hit_index`.
    pub fn select_nav_index_for_hit(&self, hit_index: usize) -> Option<usize> {
        self.select_hit_nav_indices
            .iter()
            .find_map(|&(hit, nav)| (hit == hit_index).then_some(nav))
    }
}

const POPOVER_GAP: f32 = 4.0;
const POPOVER_MARGIN: f32 = 8.0;

/// Anchor and available viewport in the same view coordinates.
#[derive(Clone, Copy)]
pub struct DatabasePopoverGeometry {
    pub anchor: FlowRect,
    pub viewport: FlowRect,
    pub avoid_keyboard: bool,
    pub fit_option_menu_to_viewport: bool,
    pub show_copy_link: bool,
}

impl DatabasePopoverGeometry {
    fn viewport_height(self) -> f32 {
        (self.viewport.h - 2.0 * POPOVER_MARGIN).max(0.0)
    }

    /// Available height for the `Select` / `Multi-select` picker inside the viewport.
    pub fn select_height_limit(self) -> f32 {
        if !self.avoid_keyboard {
            return select_popover::SELECT_POPOVER_MAX_HEIGHT;
        }
        self.viewport_height()
            .min(select_popover::SELECT_POPOVER_MAX_HEIGHT)
    }
}

/// Lay out whichever floating popover is currently open for one `affine:database` block in
/// screen space via [`place_popover`].
#[allow(clippy::too_many_arguments)]
pub fn layout_database_popover_overlay(
    data: &DatabaseData,
    ui_state: &DatabaseUiState,
    block_width: f32,
    geometry: DatabasePopoverGeometry,
    overflow_tabs: &[usize],
    theme: PlaygroundTheme,
    direction: Direction,
    locale: Locale,
    form_factor: FormFactor,
    mobile_readonly: bool,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
    pointer_in_view: impl Into<Option<Point<Pixels>>>,
    window: &Window,
) -> Option<DatabasePopoverOverlay> {
    let auth = &ui_state.authoring;
    let has_cell_popover = auth
        .active_cell
        .as_ref()
        .is_some_and(|e| matches!(e.col_type.as_str(), "select" | "multi-select" | "date"));
    let has_writable_popover = !mobile_readonly
        && (auth.database_menu.is_some()
            || auth.view_menu.is_some()
            || auth.column_menu.is_some()
            || auth.row_menu.is_some()
            || auth.lane_menu.is_some()
            || auth.calc_menu.is_some()
            || has_cell_popover
            || auth.toolbar_panel.is_some());
    let has_more_views = !form_factor.is_touch_form_factor() && ui_state.more_views_open;
    if !has_writable_popover && !has_more_views {
        return None;
    }

    let active_view = ui_state
        .active_view_id
        .as_deref()
        .and_then(|id| data.views.iter().find(|v| v.id == id))
        .or_else(|| data.views.first())?;

    let move_to = auth.row_menu.as_ref().filter(|menu| menu.move_to_open);
    let ordered_rows = if !mobile_readonly && (auth.lane_menu.is_some() || move_to.is_some()) {
        filter_search_and_sort_view_rows(active_view, data, page_titles, &ui_state.search_query)
    } else {
        Vec::new()
    };
    let palette = theme.palette();

    let ctx = DbRenderCtx {
        cell_cache: None,
        data,
        view: active_view,
        rows: &ordered_rows,
        selectable_rows: &[],
        ui_state,
        theme,
        palette,
        direction,
        locale,
        form_factor,
        width: block_width.max(1.0),
        mobile_readonly,
        now_ms,
        offset_at_ms,
        page_titles,
        pointer_in_view: pointer_in_view.into(),
        window,
    };

    let DatabasePopoverGeometry {
        anchor: anchor_screen,
        viewport,
        ..
    } = geometry;

    let mut prims = Vec::new();
    let mut hits = Vec::new();
    let mut snapshots = Vec::new();
    let place = |size: (f32, f32)| {
        place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            POPOVER_GAP,
            POPOVER_MARGIN,
        )
        .rect
    };

    let mut move_to_scroll_limit = 0.0;
    let mut row_move_to_inline = false;
    let mut select_scroll_limit = 0.0;
    let mut select_list_h = 0.0;
    let mut select_filtered_len = 0;
    let mut select_hit_nav_indices = Vec::new();
    let touch = form_factor.is_touch_form_factor();
    let (bounds, submenu_bounds, text_input_rect, scope) = if !mobile_readonly
        && let Some(menu) = &auth.database_menu
    {
        let (w, h) = super::title::measure_database_menu(geometry.show_copy_link);
        let clamped_w = w.min((viewport.w - 2.0 * POPOVER_MARGIN).max(1.0));
        let bounds = place((clamped_w, h));
        let input = super::title::render_database_menu_at(
            &ctx,
            menu,
            geometry.show_copy_link,
            bounds,
            &mut prims,
            &mut hits,
        );
        (bounds, None, Some(input), Some("database_menu"))
    } else if !mobile_readonly && let Some(menu) = &auth.view_menu {
        let bounds = place(super::view_tabs::measure_view_menu(data, menu, touch));
        let input = super::view_tabs::render_view_menu(&ctx, menu, bounds, &mut prims, &mut hits);
        (bounds, None, Some(input), Some("view_menu"))
    } else if !mobile_readonly && let Some(menu) = &auth.column_menu {
        let size = column_ops::measure_column_menu_size(ctx.view, data, menu, viewport.h, touch);
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            POPOVER_GAP,
            POPOVER_MARGIN,
        );
        let (input_rect, submenu_rect) = column_ops::render_column_menu_at(
            &ctx,
            menu,
            placed.rect,
            viewport,
            &mut prims,
            &mut hits,
        );
        (
            placed.rect,
            submenu_rect,
            Some(input_rect),
            Some("column_menu"),
        )
    } else if !mobile_readonly && let Some(menu) = &auth.row_menu {
        let bounds = place(super::row_ops::measure_row_menu_size(menu, touch));
        let submenu_x = move_to_submenu_x(bounds, viewport, direction);
        row_move_to_inline = submenu_x.is_none();
        if let Some((rect, start, scroll_limit)) = move_to.and_then(|menu| {
            render_move_to(
                &ctx, menu, bounds, viewport, submenu_x, &mut prims, &mut hits,
            )
        }) {
            move_to_scroll_limit = scroll_limit;
            if submenu_x.is_some() {
                (bounds, Some((rect, start)), None, Some("row_menu"))
            } else {
                (rect, None, None, Some("row_menu.move_to_menu"))
            }
        } else {
            super::row_ops::render_row_menu_at(&ctx, menu, bounds, &mut prims, &mut hits);
            (bounds, None, None, Some("row_menu"))
        }
    } else if !mobile_readonly && let Some(menu) = &auth.lane_menu {
        let size = super::row_ops::measure_lane_menu_size(menu, form_factor.is_touch_form_factor());
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            POPOVER_GAP,
            POPOVER_MARGIN,
        );
        super::row_ops::render_lane_menu_at(&ctx, menu, placed.rect, &mut prims, &mut hits);
        (placed.rect, None, None, Some("lane_menu"))
    } else if !mobile_readonly
        && let Some(ed) = auth
            .active_cell
            .as_ref()
            .filter(|e| matches!(e.col_type.as_str(), "select" | "multi-select"))
    {
        let fit_option_menu = auth.option_menu.is_some() && geometry.fit_option_menu_to_viewport;
        let height_limit = if fit_option_menu {
            geometry.viewport_height()
        } else {
            geometry.select_height_limit()
        };
        let max_width = (viewport.w - 2.0 * POPOVER_MARGIN).max(1.0);
        let place_select = |size: (f32, f32)| {
            if auth.option_menu.is_some() {
                place(size)
            } else {
                place_select_popover_over_cell(
                    anchor_screen,
                    size,
                    viewport,
                    direction,
                    POPOVER_MARGIN,
                )
            }
        };
        let out = select_popover::layout_select_popover(
            &ctx,
            ed,
            max_width,
            height_limit,
            fit_option_menu,
            place_select,
            &mut prims,
            &mut hits,
            &mut snapshots,
        )?;
        select_scroll_limit = out.max_scroll;
        select_list_h = out.list_h;
        select_filtered_len = out.filtered_len;
        select_hit_nav_indices = out.hit_nav_indices;
        (out.bounds, None, out.input_rect, None)
    } else if !mobile_readonly
        && let Some(ed) = auth.active_cell.as_ref().filter(|e| e.col_type == "date")
    {
        let placed = place(date_picker::measure_date_picker());
        date_picker::render_date_picker_at(&ctx, ed, placed, &mut prims, &mut hits);
        (placed, None, None, Some("date_picker"))
    } else if !mobile_readonly && let Some(menu) = &auth.calc_menu {
        let placed = place(calculate::measure_calc_menu(&ctx, &menu.column_id));
        let submenu =
            calculate::render_calc_menu_at(&ctx, menu, placed, viewport, &mut prims, &mut hits);
        (placed, submenu, None, Some("calc_menu"))
    } else if !mobile_readonly && auth.toolbar_panel == Some(ActiveToolbarPanel::AddGroup) {
        let placed = place(add_group::measure_add_group_panel());
        let field = add_group::render_add_group_panel_at(&ctx, placed, &mut prims, &mut hits);
        (placed, None, Some(field), Some("add_group"))
    } else if !mobile_readonly && let Some(panel) = auth.toolbar_panel {
        let size = filter_sort_bar::measure_toolbar_panel_size(&ctx, active_view, panel);
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            POPOVER_GAP,
            POPOVER_MARGIN,
        );
        let input_rect = filter_sort_bar::render_toolbar_panel_at(
            &ctx,
            active_view,
            panel,
            placed.rect,
            &mut prims,
            &mut hits,
        );
        let submenu = filter_sort_bar::measure_toolbar_submenu_size(&ctx, active_view, panel).map(
            |(sub_w, sub_h)| {
                let start = hits.len();
                let fits_right =
                    viewport.right() - POPOVER_MARGIN - placed.rect.right() >= sub_w + 4.0;
                let fits_left = placed.rect.x - viewport.x - POPOVER_MARGIN >= sub_w + 4.0;
                let sub_x = if (direction == ui::Direction::Rtl && fits_left) || !fits_right {
                    if fits_left {
                        placed.rect.x - sub_w - 4.0
                    } else {
                        (viewport.right() - POPOVER_MARGIN - sub_w).max(viewport.x + POPOVER_MARGIN)
                    }
                } else {
                    placed.rect.right() + 4.0
                };
                let max_y =
                    (viewport.bottom() - POPOVER_MARGIN - sub_h).max(viewport.y + POPOVER_MARGIN);
                let sub_y = placed.rect.y.clamp(viewport.y + POPOVER_MARGIN, max_y);
                let sub_rect = FlowRect::new(sub_x, sub_y, sub_w, sub_h);
                filter_sort_bar::render_toolbar_submenu_at(
                    &ctx,
                    active_view,
                    panel,
                    sub_rect,
                    &mut prims,
                    &mut hits,
                );
                (sub_rect, start)
            },
        );
        (
            placed.rect,
            submenu,
            input_rect,
            Some(toolbar_panel_scope(panel)),
        )
    } else if has_more_views {
        if overflow_tabs.is_empty() {
            return None;
        }
        let item_h = 30.0_f32;
        let menu_w = 180.0_f32.min((ctx.width - 16.0).max(120.0));
        let menu_h = overflow_tabs.len() as f32 * item_h + 8.0;
        let placed = place_popover(
            anchor_screen,
            (menu_w, menu_h),
            viewport,
            Placement::BelowStart,
            POPOVER_GAP,
            POPOVER_MARGIN,
        );
        render_more_views_popover_at(
            &ctx,
            active_view,
            overflow_tabs,
            placed.rect,
            &mut prims,
            &mut hits,
        );
        (placed.rect, None, None, Some("more_views"))
    } else {
        return None;
    };

    push_popover_snapshots(
        PopoverScope {
            scope,
            bounds,
            submenu: submenu_bounds,
            number_format_open: auth.number_format_open,
            calc_group: auth.calc_menu.as_ref().and_then(|menu| menu.open_group),
            sort_step: auth.sort_step,
            menu_column: auth
                .column_menu
                .as_ref()
                .map(|menu| menu.column_id.as_str()),
            input: text_input_rect,
            input_focused: auth
                .database_menu
                .as_ref()
                .map_or(true, |menu| menu.title_focused),
            data,
            view: active_view,
        },
        &hits,
        &prims,
        &mut snapshots,
    );

    Some(DatabasePopoverOverlay {
        bounds,
        submenu_bounds: submenu_bounds.map(|(rect, _)| rect),
        submenu_hit_start: submenu_bounds.map_or(hits.len(), |(_, start)| start),
        move_to_scroll_limit,
        row_move_to_inline,
        select_scroll_limit,
        select_list_h,
        select_filtered_len,
        select_hit_nav_indices,
        prims,
        hits,
        snapshots,
        text_input_rect,
    })
}

/// Place the `Select` / `Multi-select` tag picker directly over its anchor cell (aligned to cell
/// start, mirroring BlockSuite `0.27.5` `offset({ mainAxis: -36 })` + `autoPlacement` + `shift`),
/// flipping upward over the cell when it overflows the bottom edge and clamping inside `viewport`.
fn place_select_popover_over_cell(
    anchor: FlowRect,
    size: (f32, f32),
    viewport: FlowRect,
    direction: Direction,
    margin: f32,
) -> FlowRect {
    let w = size.0.min((viewport.w - 2.0 * margin).max(1.0));
    let h = size.1;
    let min_x = viewport.x + margin;
    let max_x = (viewport.right() - margin - w).max(min_x);
    let pref_x = if direction.is_rtl() {
        anchor.right() - w
    } else {
        anchor.x
    };
    let x = pref_x.clamp(min_x, max_x);

    let min_y = viewport.y + margin;
    let max_y = (viewport.bottom() - margin - h).max(min_y);
    let y = if anchor.y >= min_y && anchor.y + h <= viewport.bottom() - margin {
        anchor.y
    } else if anchor.bottom() - h >= min_y && anchor.bottom() <= viewport.bottom() - margin {
        anchor.bottom() - h
    } else {
        anchor.y.clamp(min_y, max_y)
    };
    FlowRect::new(x.round(), y.round(), w, h)
}

const MOVE_TO_WIDTH: f32 = 200.0;
const MOVE_TO_MARGIN: f32 = 8.0;

fn move_to_submenu_x(bounds: FlowRect, viewport: FlowRect, direction: Direction) -> Option<f32> {
    let fits_left = bounds.x - viewport.x - MOVE_TO_MARGIN >= MOVE_TO_WIDTH;
    let fits_right = viewport.right() - MOVE_TO_MARGIN - bounds.right() >= MOVE_TO_WIDTH;
    if fits_left && (direction.is_rtl() || !fits_right) {
        Some(bounds.x - MOVE_TO_WIDTH)
    } else {
        fits_right.then(|| bounds.right())
    }
}

fn render_move_to(
    ctx: &DbRenderCtx<'_>,
    menu: &RowMenuState,
    bounds: FlowRect,
    viewport: FlowRect,
    submenu_x: Option<f32>,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<(FlowRect, usize, f32)> {
    let origin = menu.origin_bucket_key.as_deref()?;
    let group_by = super::resolve_effective_group_by(ctx.view, ctx.data)?;
    let mut groups = super::group_view_rows_with_titles(
        ctx.rows,
        ctx.view,
        &group_by,
        ctx.data,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
    );
    groups.retain(|group| group.key != origin);
    if groups.is_empty() {
        return None;
    }
    let inline = submenu_x.is_none();
    if !inline {
        super::row_ops::render_row_menu_at(ctx, menu, bounds, prims, hits);
    }
    let start = hits.len();
    let back_rows = usize::from(inline);
    let min_y = viewport.y + MOVE_TO_MARGIN;
    let max_y = viewport.bottom() - MOVE_TO_MARGIN;
    let height = (ROW_MENU_ITEM_H * (groups.len() + back_rows) as f32 + 2.0 * ROW_MENU_PAD)
        .min((max_y - min_y).max(1.0));
    let anchor_y = if inline {
        bounds.y
    } else {
        bounds.y + ROW_MENU_ITEM_H + ROW_MENU_PAD
    };
    let rect = FlowRect::new(
        submenu_x.unwrap_or(bounds.x),
        anchor_y.clamp(min_y, (max_y - height).max(min_y)),
        if inline { bounds.w } else { MOVE_TO_WIDTH },
        height,
    );
    let visible_count = (((height - 2.0 * ROW_MENU_PAD) / ROW_MENU_ITEM_H).floor() as usize)
        .saturating_sub(back_rows);
    let last_start = groups.len().saturating_sub(visible_count);
    let first = ((menu.move_to_scroll_y as f32 / ROW_MENU_ITEM_H).round() as usize).min(last_start);
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    if inline {
        push_menu_item(
            ctx,
            rect,
            rect.y + ROW_MENU_PAD,
            Key::EditorDatabaseRowMenuMoveTo.t(ctx.locale),
            Some(IconPaint::from_def(&ui_tokens::icons::ARROW_LEFT_SMALL)),
            DatabaseAuthoringHitKind::RowMenuBackFromMoveTo,
            false,
            prims,
            hits,
        );
    }
    for (idx, group) in groups
        .into_iter()
        .skip(first)
        .take(visible_count)
        .enumerate()
    {
        let label = if group.key == super::group::UNGROUPS_KEY {
            Cow::Borrowed(Key::EditorDatabaseRowMenuUngroup.t(ctx.locale))
        } else {
            group.label.text(ctx.locale)
        };
        push_menu_item(
            ctx,
            rect,
            rect.y + ROW_MENU_PAD + ROW_MENU_ITEM_H * (idx + back_rows) as f32,
            &label,
            None,
            DatabaseAuthoringHitKind::RowMenuMoveToGroup {
                row_id: menu.row_id.clone(),
                origin_bucket_key: origin.to_owned(),
                target_bucket_key: group.key,
                before_row_id: group.rows.first().map(|row| row.row_id.clone()),
            },
            false,
            prims,
            hits,
        );
    }
    Some((rect, start, last_start as f32 * ROW_MENU_ITEM_H))
}

fn render_more_views_popover_at(
    ctx: &DbRenderCtx<'_>,
    active_view: &blocksuite_playground_doc::read::DatabaseView,
    overflow: &[usize],
    menu_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let item_h = 30.0_f32;
    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    for (row_idx, &tab_idx) in overflow.iter().enumerate() {
        let Some(view) = ctx.data.views.get(tab_idx) else {
            continue;
        };
        let is_active = view.id == active_view.id;
        let label = tab_label_for(view, ctx.locale);
        let item_rect = FlowRect::new(
            menu_rect.x + 4.0,
            menu_rect.y + 4.0 + row_idx as f32 * item_h,
            (menu_rect.w - 8.0).max(1.0),
            item_h,
        );
        if is_active {
            prims.push(DatabasePrim::Quad {
                rect: item_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let row_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            if is_active { 500.0 } else { 400.0 },
            if is_active {
                ctx.palette.text_primary
            } else {
                ctx.palette.text_secondary
            },
        );
        let (_, row_layout) =
            ctx.truncate_text(label, row_style, (item_rect.w - 16.0).max(1.0), item_h);
        prims.push(DatabasePrim::Text {
            x: item_rect.x + 8.0,
            y: item_rect.y,
            layout: row_layout,
            clip: Some(item_rect),
        });
        hits.push(DatabaseAuthoringHit {
            rect: item_rect,
            kind: DatabaseAuthoringHitKind::SwitchView {
                view_id: view.id.clone(),
            },
            scrolls_x: false,
        });
    }
}
