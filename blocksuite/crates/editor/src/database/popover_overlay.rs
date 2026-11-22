//! Screen-space overlay popover layout for `affine:database` (`ColumnMenu`, `SelectPicker`,
//! and `ToolbarPanel`), placed via [`crate::overlays::place_popover`] so opening any popover
//! never shifts document flow or changes `affine:database` block height.

use std::collections::BTreeMap;

use blocksuite_playground_doc::read::DatabaseData;
use ui::{Direction, Window};

use crate::{
    block_flow::{FlowRect, FormFactor, InlineStyle},
    overlays::{Placement, place_popover},
    theme::{FONT_SANS, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    ActiveToolbarPanel, DatabaseUiState, add_group,
    authoring::{DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePopoverAnchor},
    calculate, column_ops, date_picker, eval_database_filter_with_titles, filter_sort_bar,
    render::{DatabasePrim, DbRenderCtx},
    search, select_popover, sort_database_rows_with_titles,
    view_tabs::tab_label_for,
};

/// Screen-space geometry, paint primitives, and hit targets for an active database popover.
#[derive(Clone)]
pub struct DatabasePopoverOverlay {
    /// Outer popover card bounds in screen space.
    pub bounds: FlowRect,
    /// Optional floating submenu bounds in screen space (e.g. column type submenu).
    pub submenu_bounds: Option<FlowRect>,
    submenu_hit_start: usize,
    /// Paint primitives in screen space (absolute window coordinates).
    pub prims: Vec<DatabasePrim>,
    /// Interactive hit targets in screen space.
    pub hits: Vec<DatabaseAuthoringHit>,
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
}

/// Lay out whichever floating popover is currently open for one `affine:database` block in
/// screen space, anchored to `anchor` (translated by `block_screen_origin` and `scroll_x`) and
/// placed inside the viewport below `topbar_h` via [`place_popover`].
#[allow(clippy::too_many_arguments)]
pub fn layout_database_popover_overlay(
    data: &DatabaseData,
    ui_state: &DatabaseUiState,
    block_screen_origin: (f32, f32),
    block_width: f32,
    scroll_x: f32,
    anchor: Option<DatabasePopoverAnchor>,
    overflow_tabs: &[usize],
    window_size: (f32, f32),
    topbar_h: f32,
    theme: PlaygroundTheme,
    direction: Direction,
    form_factor: FormFactor,
    mobile_readonly: bool,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
    window: &Window,
) -> Option<DatabasePopoverOverlay> {
    let auth = &ui_state.authoring;
    let has_cell_popover = auth
        .active_cell
        .as_ref()
        .is_some_and(|e| matches!(e.col_type.as_str(), "select" | "multi-select" | "date"));
    let has_writable_popover = !mobile_readonly
        && (auth.view_menu.is_some()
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

    let filtered_rows: Vec<_> = match active_view.filter.as_ref() {
        Some(f) => data
            .rows
            .iter()
            .filter(|r| eval_database_filter_with_titles(f, data, r, page_titles))
            .cloned()
            .collect(),
        None => data.rows.clone(),
    };
    let ordered_rows = sort_database_rows_with_titles(
        &filtered_rows,
        active_view.sort.as_ref(),
        data,
        page_titles,
    );
    let palette = theme.palette();

    let ctx = DbRenderCtx {
        data,
        view: active_view,
        rows: &ordered_rows,
        selectable_rows: &[],
        ui_state,
        theme,
        palette,
        direction,
        form_factor,
        width: block_width.max(1.0),
        mobile_readonly,
        now_ms,
        offset_at_ms,
        page_titles,
        window,
    };

    let viewport = FlowRect::new(
        0.0,
        topbar_h,
        window_size.0.max(1.0),
        (window_size.1 - topbar_h).max(1.0),
    );
    let anchor_screen = match anchor {
        Some(a) => FlowRect::new(
            block_screen_origin.0 + a.rect.x - if a.scrolls_x { scroll_x } else { 0.0 },
            block_screen_origin.1 + a.rect.y,
            a.rect.w,
            a.rect.h,
        ),
        None => FlowRect::new(
            block_screen_origin.0 + 16.0,
            block_screen_origin.1 + 72.0,
            120.0,
            28.0,
        ),
    };

    let mut prims = Vec::new();
    let mut hits = Vec::new();
    let place = |size: (f32, f32)| {
        place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        )
        .rect
    };

    let (bounds, submenu_bounds, text_input_rect) = if !mobile_readonly
        && let Some(menu) = &auth.view_menu
    {
        let bounds = place(super::view_tabs::measure_view_menu(data, menu));
        let input = super::view_tabs::render_view_menu(&ctx, menu, bounds, &mut prims, &mut hits);
        (bounds, None, Some(input))
    } else if !mobile_readonly && let Some(menu) = &auth.column_menu {
        let size = column_ops::measure_column_menu_size(data, menu, viewport.h);
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        let (input_rect, submenu_rect) = column_ops::render_column_menu_at(
            &ctx,
            menu,
            placed.rect,
            viewport,
            &mut prims,
            &mut hits,
        );
        (placed.rect, submenu_rect, Some(input_rect))
    } else if !mobile_readonly && let Some(menu) = &auth.row_menu {
        let size = super::row_ops::measure_row_menu_size();
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        super::row_ops::render_row_menu_at(&ctx, menu, placed.rect, &mut prims, &mut hits);
        (placed.rect, None, None)
    } else if !mobile_readonly && let Some(menu) = &auth.lane_menu {
        let size = super::row_ops::measure_lane_menu_size(menu);
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        super::row_ops::render_lane_menu_at(&ctx, menu, placed.rect, &mut prims, &mut hits);
        (placed.rect, None, None)
    } else if !mobile_readonly
        && let Some(ed) = auth
            .active_cell
            .as_ref()
            .filter(|e| matches!(e.col_type.as_str(), "select" | "multi-select"))
    {
        let size = select_popover::measure_select_popover_size(&ctx, ed)?;
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        let input_rect =
            select_popover::render_select_popover_at(&ctx, ed, placed.rect, &mut prims, &mut hits);
        (placed.rect, None, input_rect)
    } else if !mobile_readonly
        && let Some(ed) = auth.active_cell.as_ref().filter(|e| e.col_type == "date")
    {
        let placed = place(date_picker::measure_date_picker());
        date_picker::render_date_picker_at(&ctx, ed, placed, &mut prims, &mut hits);
        (placed, None, None)
    } else if !mobile_readonly && let Some((column_id, _)) = &auth.calc_menu {
        let placed = place(calculate::measure_calc_menu(&ctx, column_id));
        calculate::render_calc_menu_at(&ctx, column_id, placed, &mut prims, &mut hits);
        (placed, None, None)
    } else if !mobile_readonly && auth.toolbar_panel == Some(ActiveToolbarPanel::Search) {
        let placed = place(search::measure_search_panel());
        let field = search::render_search_panel_at(&ctx, placed, &mut prims, &mut hits);
        (placed, None, Some(field))
    } else if !mobile_readonly && auth.toolbar_panel == Some(ActiveToolbarPanel::AddGroup) {
        let placed = place(add_group::measure_add_group_panel());
        let field = add_group::render_add_group_panel_at(&ctx, placed, &mut prims, &mut hits);
        (placed, None, Some(field))
    } else if !mobile_readonly && let Some(panel) = auth.toolbar_panel {
        let size = filter_sort_bar::measure_toolbar_panel_size(&ctx, active_view, panel);
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        let input_rect = filter_sort_bar::render_toolbar_panel_at(
            &ctx,
            active_view,
            panel,
            placed.rect,
            &mut prims,
            &mut hits,
        );
        (placed.rect, None, input_rect)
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
            4.0,
            8.0,
        );
        render_more_views_popover_at(
            &ctx,
            active_view,
            overflow_tabs,
            placed.rect,
            &mut prims,
            &mut hits,
        );
        (placed.rect, None, None)
    } else {
        return None;
    };

    Some(DatabasePopoverOverlay {
        bounds,
        submenu_bounds: submenu_bounds.map(|(rect, _)| rect),
        submenu_hit_start: submenu_bounds.map_or(hits.len(), |(_, start)| start),
        prims,
        hits,
        text_input_rect,
    })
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
        let label = tab_label_for(view);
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
