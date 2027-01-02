//! Shared database block header (title, view tabs, mobile read-only notice) and view dispatcher.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockNode, DatabaseData, DatabaseView, DatabaseViewMode};
use ui::Window;

use crate::{
    block_flow::{CodeScroll, FlowRect, InlineBaseline, InlineStyle, layout_inline},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, PlaygroundTheme, TYPOGRAPHY},
};

pub(super) use super::render_types::DbRenderCtx;
pub use super::render_types::{DatabaseLayoutOutput, DatabasePrim};
use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitKind, DatabasePopoverAnchor,
    DatabaseUiState, InlineAxis, filter_search_and_sort_view_rows, filter_sort_bar,
    render_calendar, render_chrome, render_kanban, render_table, render_table_parts,
    rich_cell_cache::{CellCacheEnvironment, DatabaseBlockCellCache},
    snapshot_regions::{SnapshotLayout, ViewGeometry},
    table_selection,
};

/// Lay out an `affine:database` block with its header, view-switcher tabs, optional mobile
/// read-only banner, and active view (`Table`, `Kanban`, or `Calendar`).
#[allow(clippy::too_many_arguments)]
pub fn layout_database_block(
    data: &DatabaseData,
    ui_state: &DatabaseUiState,
    width: f32,
    theme: PlaygroundTheme,
    direction: ui::Direction,
    locale: crate::i18n::Locale,
    form_factor: crate::block_flow::FormFactor,
    mobile_readonly: bool,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
    window: &Window,
) -> DatabaseLayoutOutput {
    layout_database_block_cached(
        data,
        &[],
        ui_state,
        width,
        theme,
        direction,
        locale,
        form_factor,
        mobile_readonly,
        mobile_readonly,
        false,
        now_ms,
        offset_at_ms,
        page_titles,
        window,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_database_block_cached(
    data: &DatabaseData,
    row_blocks: &[BlockNode],
    ui_state: &DatabaseUiState,
    width: f32,
    theme: PlaygroundTheme,
    direction: ui::Direction,
    locale: crate::i18n::Locale,
    form_factor: crate::block_flow::FormFactor,
    mobile_readonly: bool,
    write_readonly: bool,
    phone_calendar_can_add: bool,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
    window: &Window,
    cache: Option<(&RefCell<DatabaseBlockCellCache>, u64)>,
) -> DatabaseLayoutOutput {
    let palette = theme.palette();
    let axis = InlineAxis::new(direction, width);
    let mut prims = Vec::new();
    let mut hits = Vec::new();

    let fallback_view = super::view_tabs::default_table_view(locale);
    let active_view =
        super::view_tabs::active_render_view(data, ui_state.active_view_id.as_deref())
            .unwrap_or(&fallback_view);

    let title_rect = FlowRect::new(0.0, 8.0, width, 28.0);
    let title_text = super::title::display_text(&data.title.plain, locale);
    let title_editing = ui_state.authoring.title_editing && !mobile_readonly;
    let mut authoring_hits = Vec::new();
    let (title_hit_rect, database_ops_rect) = super::title::layout_title_row(
        title_text,
        title_rect,
        axis,
        direction,
        title_editing,
        !write_readonly && !mobile_readonly,
        ui_state.authoring.database_menu.is_some(),
        &palette,
        window,
        &mut prims,
        &mut authoring_hits,
    );
    let views_to_show: Vec<&DatabaseView> = if data.views.is_empty() {
        vec![active_view]
    } else {
        data.views.iter().collect()
    };
    let is_touch = form_factor.is_touch_form_factor();
    let mut snapshots = SnapshotLayout::new();
    let mut accessibility = is_touch.then(|| super::DatabaseAccessibility {
        title: title_text.into(),
        title_rect,
        tabs: Vec::new(),
        new_record: None,
        table: Default::default(),
    });
    let tab_h = if is_touch { 34.0_f32 } else { 28.0_f32 };
    let tab_gap = 4.0_f32;
    let strip_left = 8.0_f32;
    let strip_right = (width - 8.0).max(strip_left + 1.0);
    let strip_w = (strip_right - strip_left).max(1.0);
    let max_tab_w = (width - 16.0).clamp(64.0, 180.0);
    let hover_filled = theme
        .css_var("--affine-hover-color-filled")
        .unwrap_or(palette.hover);
    let base_ctx = DbRenderCtx {
        data,
        view: active_view,
        rows: &[],
        selectable_rows: &[],
        ui_state,
        theme,
        palette,
        direction,
        locale,
        form_factor,
        width,
        mobile_readonly,
        now_ms,
        offset_at_ms,
        page_titles,
        pointer_in_view: None,
        window,
        cell_cache: None,
    };
    let measured_tabs =
        render_chrome::measure_view_tabs(&base_ctx, active_view, &views_to_show, tab_h, max_tab_w);
    if !mobile_readonly {
        authoring_hits.push(DatabaseAuthoringHit {
            rect: title_hit_rect,
            kind: DatabaseAuthoringHitKind::EditDatabaseTitle,
            scrolls_x: false,
        });
    }
    let mut y = 40.0_f32;
    let mut inline_toolbar_anchor: Option<FlowRect> = None;
    let mut more_views_anchor: Option<FlowRect> = None;
    let mut wrap_toolbar_below = false;
    let mut overflow_tabs: Vec<usize> = Vec::new();
    let mut view_tabs_scroll_px = 0.0_f32;
    let mut view_tabs_max_scroll_px = 0.0_f32;
    if is_touch {
        const FADE_STEP_W: f32 = 4.0;
        const FADE_STEPS: usize = 6;
        const FADE_W: f32 = FADE_STEP_W * FADE_STEPS as f32;
        const RIGHT_FADE_ALPHAS: [f32; FADE_STEPS] = [0.08, 0.24, 0.45, 0.68, 0.86, 0.96];
        const LEFT_FADE_ALPHAS: [f32; FADE_STEPS] = [0.96, 0.86, 0.68, 0.45, 0.24, 0.08];
        // A writable view bar ends with the `+` of `0.27.5` `DataViewHeaderViews.renderMore`.
        let add_view_w = if mobile_readonly || write_readonly {
            0.0
        } else {
            tab_h
        };
        let total_w: f32 = measured_tabs.iter().map(|t| t.w).sum::<f32>()
            + measured_tabs.len().saturating_sub(1) as f32 * tab_gap
            + if add_view_w > 0.0 {
                tab_gap + add_view_w
            } else {
                0.0
            };
        let max_scroll = (total_w - strip_w).max(0.0);
        view_tabs_max_scroll_px = max_scroll;
        let mut scroll_x = ui_state.view_tabs_scroll_px.clamp(0.0, max_scroll);
        if ui_state.reveal_active_tab {
            let mut tab_offset = 0.0_f32;
            let last_idx = measured_tabs.len().saturating_sub(1);
            for (idx, tab) in measured_tabs.iter().enumerate() {
                if tab.is_active {
                    let left_pad = if idx > 0 && max_scroll > FADE_W {
                        FADE_W + 4.0
                    } else {
                        0.0
                    };
                    let right_pad = if idx < last_idx && max_scroll > FADE_W {
                        FADE_W + 4.0
                    } else {
                        0.0
                    };
                    if tab_offset + tab.w + right_pad > scroll_x + strip_w {
                        scroll_x =
                            (tab_offset + tab.w + right_pad - strip_w).clamp(0.0, max_scroll);
                    }
                    if tab_offset - left_pad < scroll_x {
                        scroll_x = (tab_offset - left_pad).clamp(0.0, max_scroll);
                    }
                    break;
                }
                tab_offset += tab.w + tab_gap;
            }
        }
        view_tabs_scroll_px = scroll_x;
        let snapped = crate::scroll::snap_device_pixel(scroll_x, window.scale_factor());
        let clip_rect = axis.map_rect(FlowRect::new(strip_left, y, strip_w, tab_h));
        let mut cursor = strip_left - snapped;
        let mut active_bounds: Option<(f32, f32)> = None;
        for tab in &measured_tabs {
            let tab_right = cursor + tab.w;
            if tab.is_active {
                active_bounds = Some((cursor, tab_right));
            }
            if tab_right > strip_left + 1.0 && cursor < strip_right - 1.0 {
                let before = hits.len();
                render_chrome::emit_view_tab(
                    &base_ctx,
                    axis,
                    tab,
                    cursor,
                    y,
                    tab_h,
                    hover_filled,
                    Some(clip_rect),
                    &mut prims,
                    &mut hits,
                );
                if let Some(hit) = hits.get(before)
                    && let Some(accessibility) = &mut accessibility
                {
                    accessibility.tabs.push(super::DatabaseViewTab {
                        id: tab.view.id.clone(),
                        label: super::view_tabs::tab_label_for(tab.view, locale).into(),
                        rect: hit.rect,
                        selected: tab.is_active,
                    });
                }
            }
            cursor += tab.w + tab_gap;
        }
        // Only a fully shown `+` takes presses; the strip scrolls to reveal it.
        // Half a pixel of slack keeps the `+` after the scroll snaps to the device pixel grid.
        if add_view_w > 0.0
            && cursor >= strip_left - 0.5
            && cursor + add_view_w <= strip_right + 0.5
        {
            let rect = axis.map_rect(FlowRect::new(cursor, y, add_view_w, tab_h));
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(
                    rect.x + (add_view_w - 16.0) * 0.5,
                    rect.y + (tab_h - 16.0) * 0.5,
                    16.0,
                    16.0,
                ),
                icon: IconPaint::from_def(&ui_tokens::icons::PLUS),
                color: palette.icon,
            });
            authoring_hits.push(DatabaseAuthoringHit {
                rect,
                kind: DatabaseAuthoringHitKind::AddView,
                scrolls_x: false,
            });
        }
        let right_overlaps =
            active_bounds.is_some_and(|(l, r)| r > strip_right - FADE_W && l < strip_right);
        let left_overlaps =
            active_bounds.is_some_and(|(l, r)| l < strip_left + FADE_W && r > strip_left);
        if max_scroll - scroll_x > 1.0 && !right_overlaps {
            render_chrome::push_edge_fade(
                axis,
                strip_right - FADE_W,
                y,
                FADE_STEP_W,
                tab_h,
                strip_left,
                strip_right,
                palette.background,
                &RIGHT_FADE_ALPHAS,
                &mut prims,
            );
        }
        if scroll_x > 1.0 && !left_overlaps {
            render_chrome::push_edge_fade(
                axis,
                strip_left,
                y,
                FADE_STEP_W,
                tab_h,
                strip_left,
                strip_right,
                palette.background,
                &LEFT_FADE_ALPHAS,
                &mut prims,
            );
        }
    } else {
        let desktop = render_chrome::render_desktop_view_tabs(
            &base_ctx,
            active_view,
            axis,
            &measured_tabs,
            y,
            tab_h,
            tab_gap,
            strip_left,
            strip_right,
            hover_filled,
            !(mobile_readonly || write_readonly),
            &mut prims,
            &mut hits,
            &mut authoring_hits,
        );
        inline_toolbar_anchor = desktop.inline_toolbar_anchor;
        more_views_anchor = desktop.more_views_anchor;
        wrap_toolbar_below = desktop.wrap_toolbar_below;
        overflow_tabs = desktop.overflow_tabs;
    }
    y += tab_h + 8.0;

    // 3. Optional mobile read-only notice banner.
    if mobile_readonly && ui_state.mobile_readonly_notice {
        let banner_h = 34.0;
        let banner_rect = FlowRect::new(8.0, y, (width - 16.0).max(1.0), banner_h);
        let warn_bg = theme
            .css_var("--affine-v2-layer-background-error")
            .or_else(|| theme.css_var("--affine-tag-yellow"))
            .unwrap_or(palette.background_secondary);
        prims.push(DatabasePrim::Quad {
            rect: banner_rect,
            fill: Some(warn_bg),
            border: Some(palette.border),
            radius: 6.0,
            dashed: false,
        });
        let notice_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            palette.text_primary,
        );
        let notice_layout = Rc::new(layout_inline(
            Key::EditorDatabaseMobileReadonlyNotice.t(locale),
            &notice_style,
            (banner_rect.w - 16.0).max(1.0),
            16.0,
            InlineBaseline::Of(&notice_style),
            super::title::text_align(direction),
            window,
        ));
        let notice_h = (notice_layout.height() + 12.0).max(banner_h);
        if let Some(DatabasePrim::Quad { rect, .. }) = prims.last_mut() {
            rect.h = notice_h;
        }
        prims.push(DatabasePrim::Text {
            x: banner_rect.x + 8.0,
            y: banner_rect.y + 6.0,
            layout: notice_layout,
            clip: Some(FlowRect::new(
                banner_rect.x + 8.0,
                banner_rect.y + 4.0,
                (banner_rect.w - 16.0).max(1.0),
                notice_h - 8.0,
            )),
        });
        y += notice_h + 8.0;
    }

    // 4. Filter and sort rows for the active view.
    let ordered_rows =
        filter_search_and_sort_view_rows(active_view, data, page_titles, &ui_state.search_query);

    let cell_cache = cache.map(|(cache, env_rev)| {
        cache.borrow_mut().begin_pass(
            CellCacheEnvironment::new(theme, locale, window, env_rev),
            ordered_rows.len(),
        );
        cache
    });
    let ctx = DbRenderCtx {
        rows: &ordered_rows,
        cell_cache,
        ..base_ctx
    };
    // A grouped Table groups its rows once, for select-all and for the Table body.
    let table_groups = table_selection::table_groups(&ctx);
    let selectable_rows = match &table_groups {
        Some(groups) => table_selection::group_row_ids(groups, &ui_state.collapsed_groups),
        None => render_table_parts::selectable_rows(&ctx),
    };
    let ctx = DbRenderCtx {
        selectable_rows: &selectable_rows,
        ..ctx
    };

    // 4b. Active Filter/Sort chips on Desktop (triggers already sit inline on the tab row) or
    //     compact wrapping toolbar on Touch / narrow Desktop containers. Open dropdown panels
    //     render in screen-space `Overlays` so opening a panel never changes block height.
    let (y, toolbar_anchor) = if is_touch || wrap_toolbar_below {
        let writable = !(mobile_readonly || write_readonly);
        filter_sort_bar::render_view_toolbar(
            &ctx,
            active_view,
            y,
            writable,
            &mut prims,
            &mut authoring_hits,
        )
    } else {
        let next_y = filter_sort_bar::render_active_rule_chips(
            &ctx,
            active_view,
            y,
            &mut prims,
            &mut authoring_hits,
        );
        (next_y, inline_toolbar_anchor)
    };

    // 5. A Table with checked rows shows its selection bar above the sideways scroll area, so
    //    the bar and its `Delete` / `Clear` targets stay in place while the table scrolls.
    let y = if matches!(
        active_view.mode,
        DatabaseViewMode::Table | DatabaseViewMode::Unknown(_)
    ) {
        y + render_table_parts::render_selection_bar(&ctx, 8.0, y, &mut prims, &mut authoring_hits)
    } else {
        y
    };

    // 6. Render active view content starting at `y`.
    let content_top = y;
    let row_icons: HashMap<_, _> = row_blocks
        .iter()
        .filter_map(|row| {
            let icon = super::row_type_icon(row);
            (icon.name != ui_tokens::icons::TEXT.name).then_some((row.id.as_str(), icon))
        })
        .collect();
    let mut frozen = 0.0;
    let mut sticky_prim_ranges = Vec::new();
    let kanban = if active_view.mode == DatabaseViewMode::Kanban {
        render_kanban::layout_kanban_lanes(&ctx)
    } else {
        None
    };
    let (
        content_h,
        content_max_x,
        view_prims,
        view_hits,
        view_auth_hits,
        view_popover_anchor,
        active_cell,
    ) = match active_view.mode {
        DatabaseViewMode::Table | DatabaseViewMode::Unknown(_) => render_table::render_table_view(
            &ctx,
            &row_icons,
            table_groups,
            content_top,
            !write_readonly,
            &mut frozen,
            &mut sticky_prim_ranges,
            accessibility
                .as_mut()
                .map(|info| &mut info.table)
                .or_else(|| snapshots.table_geometry()),
        ),
        DatabaseViewMode::Kanban => {
            render_kanban::render_kanban_view(&ctx, &row_icons, content_top, kanban.as_ref())
        }
        DatabaseViewMode::Calendar => {
            let (h, mx, vp, vh, vah, pa) = render_calendar::render_calendar_view(
                &ctx,
                content_top,
                phone_calendar_can_add,
                !(mobile_readonly || write_readonly),
            );
            let cal_active = ui_state
                .authoring
                .active_cell
                .as_ref()
                .filter(|ed| ed.col_type == "title")
                .and_then(|ed| {
                    vah.iter().find_map(|hit| match &hit.kind {
                        super::DatabaseAuthoringHitKind::CalendarDragEventStart {
                            row_id,
                            day_index,
                        } if row_id == &ed.row_id
                            && ed.calendar_day_index.is_none_or(|d| d == *day_index) =>
                        {
                            Some(super::DatabaseActiveCellLayout {
                                rect: hit.rect,
                                scrolls_x: false,
                                cell: Some((ed.row_id.clone(), ed.column_id.clone())),
                                rich_hit: None,
                            })
                        }
                        _ => None,
                    })
                });
            (
                h,
                mx,
                vp,
                vh,
                vah,
                pa.map(|(x, y)| DatabasePopoverAnchor {
                    rect: FlowRect::new(x, y, 120.0, 28.0),
                    scrolls_x: false,
                }),
                cal_active,
            )
        }
    };

    if let Some(cache) = cell_cache {
        cache.borrow_mut().finish_pass(data.rows.len());
    }

    if let Some(accessibility) = &mut accessibility {
        accessibility.table.primitive_offset = prims.len() + 1;
        accessibility.new_record = view_hits
            .iter()
            .find(|hit| {
                matches!(
                    hit.kind,
                    DatabaseHitKind::AddRow | DatabaseHitKind::CalendarNewRow { .. }
                )
            })
            .cloned();
    }
    snapshots.seal_table(
        accessibility.as_ref().map(|info| &info.table),
        prims.len() + 1,
    );
    let view_prims_base = prims.len();
    for range in &mut sticky_prim_ranges {
        range.start += view_prims_base;
        range.end += view_prims_base;
    }
    prims.extend(view_prims);
    hits.extend(view_hits);
    authoring_hits.extend(view_auth_hits);

    let active_tab = super::view_tabs::view_menu_trigger(
        &hits,
        active_view,
        !mobile_readonly && !data.views.is_empty(),
        &mut authoring_hits,
    );
    let popover_anchor = if ui_state.authoring.database_menu.is_some() {
        database_ops_rect.map(|rect| DatabasePopoverAnchor {
            rect,
            scrolls_x: false,
        })
    } else if ui_state
        .authoring
        .view_menu
        .as_ref()
        .is_some_and(|menu| menu.settings)
    {
        toolbar_anchor.map(|rect| DatabasePopoverAnchor {
            rect,
            scrolls_x: false,
        })
    } else if let Some(menu) = ui_state.authoring.view_menu.as_ref() {
        super::view_tabs::view_menu_anchor(&hits, more_views_anchor, active_tab, &menu.view_id)
    } else if let Some(anchor) = ui_state
        .authoring
        .row_menu
        .as_ref()
        .and_then(|menu| super::row_ops::row_menu_hit_anchor(menu, &authoring_hits))
    {
        Some(anchor)
    } else if ui_state.authoring.column_menu.is_some()
        || ui_state.authoring.row_menu.is_some()
        || ui_state.authoring.lane_menu.is_some()
        || ui_state.authoring.calc_menu.is_some()
        || ui_state
            .authoring
            .active_cell
            .as_ref()
            .is_some_and(|e| matches!(e.col_type.as_str(), "select" | "multi-select" | "date"))
    {
        view_popover_anchor
    } else if let Some(trigger) = match ui_state.authoring.toolbar_panel {
        Some(super::ActiveToolbarPanel::NewView) => Some(super::DatabaseAuthoringHitKind::AddView),
        Some(super::ActiveToolbarPanel::AddGroup) => Some(super::DatabaseAuthoringHitKind::View(
            super::DatabaseViewAction::OpenAddGroup,
        )),
        // The setup menu of a Calendar without a date property opens at its button.
        Some(super::ActiveToolbarPanel::CalendarStart)
            if !ui_state.authoring.toolbar_from_settings =>
        {
            Some(super::DatabaseAuthoringHitKind::View(
                super::DatabaseViewAction::OpenCalendarSetup,
            ))
        }
        _ => None,
    } {
        authoring_hits
            .iter()
            .find(|h| h.kind == trigger)
            .map(|h| DatabasePopoverAnchor {
                rect: h.rect,
                scrolls_x: h.scrolls_x,
            })
    } else if ui_state.authoring.toolbar_panel.is_some() {
        toolbar_anchor.map(|rect| DatabasePopoverAnchor {
            rect,
            scrolls_x: false,
        })
    } else if ui_state.more_views_open && !overflow_tabs.is_empty() {
        more_views_anchor.map(|rect| DatabasePopoverAnchor {
            rect,
            scrolls_x: false,
        })
    } else {
        None
    };

    let total_height = (content_top + content_h + 10.0).ceil();
    // Outer database container (`databaseBlockStyles`: primary background, zero outer grey frame).
    prims.insert(
        0,
        DatabasePrim::Quad {
            rect: FlowRect::new(0.0, 0.0, width, total_height),
            fill: Some(palette.background),
            border: None,
            radius: 8.0,
            dashed: false,
        },
    );
    for range in &mut sticky_prim_ranges {
        range.start += 1;
        range.end += 1;
    }

    let initial_x = if direction.is_rtl() && active_view.mode != DatabaseViewMode::Calendar {
        content_max_x
    } else {
        0.0
    };
    let right = 8.0 + frozen;
    let pinned =
        |r: FlowRect| frozen > 0.0 && r.x >= 4.0 && r.x < right && r.right() <= right + 4.0;
    if frozen > 0.0 {
        for hit in &mut authoring_hits {
            if hit.scrolls_x && pinned(hit.rect) {
                hit.scrolls_x = false;
            }
        }
        let mut fixed_controls = Vec::new();
        for hit in &mut hits {
            if hit.scrolls_x
                && hit.rect.x < right
                && hit.rect.right() > right
                && matches!(
                    hit.kind,
                    DatabaseHitKind::AddRow | DatabaseHitKind::OpenRecord { .. }
                )
            {
                let mut fixed = hit.clone();
                fixed.rect.w = right - fixed.rect.x;
                fixed.scrolls_x = false;
                fixed_controls.push(fixed);
            }
            if hit.scrolls_x && pinned(hit.rect) {
                hit.scrolls_x = false;
            }
        }
        hits.extend(fixed_controls);
    }
    let popover_anchor = popover_anchor.map(|mut a| {
        if pinned(a.rect) {
            a.scrolls_x = false;
        }
        a
    });
    let active_cell = active_cell.map(|mut a| {
        if pinned(a.rect) {
            a.scrolls_x = false;
        }
        a
    });
    let table = matches!(
        active_view.mode,
        DatabaseViewMode::Table | DatabaseViewMode::Unknown(_)
    );
    let scroll_left = if table && frozen == 0.0 {
        0.0
    } else {
        8.0 + frozen
    };
    let scroll_right = if table { width } else { width - 8.0 };
    let code_scroll = (content_max_x > 0.0).then(|| CodeScroll {
        area: FlowRect::new(
            scroll_left,
            content_top,
            (scroll_right - scroll_left).max(1.0),
            content_h,
        ),
        max_x: content_max_x,
        initial_x,
    });

    let active_mode_label = active_view.mode.as_str();
    let (cal_y, cal_m) = render_calendar::resolve_calendar_display_month(
        active_view,
        data,
        &ordered_rows,
        ui_state,
        form_factor,
        now_ms,
        offset_at_ms,
    );
    let mut plain_parts = vec![format!(
        "{title_text} [{active_mode_label}: {}]",
        active_view.name
    )];
    if active_view.mode == DatabaseViewMode::Calendar {
        plain_parts.push(format!("{cal_y:04}-{cal_m:02}"));
    }
    if mobile_readonly && ui_state.mobile_readonly_notice {
        plain_parts.push(
            Key::EditorDatabaseMobileReadonlyNotice
                .t(locale)
                .to_string(),
        );
    }
    for row in &ordered_rows {
        let resolved_title = super::resolve_rich_text_display(&row.title, page_titles, locale);
        if !resolved_title.trim().is_empty() {
            plain_parts.push(resolved_title);
        }
    }

    snapshots.collect(
        &ctx,
        ViewGeometry {
            hits: &hits,
            authoring_hits: &authoring_hits,
            overflow_count: overflow_tabs.len(),
            content_top,
            calendar_month: (cal_y, cal_m),
            kanban: kanban.as_ref(),
        },
    );

    DatabaseLayoutOutput {
        height: total_height,
        plain: plain_parts.join(" | "),
        prims,
        sticky_prim_ranges,
        code_scroll,
        hits,
        authoring_hits,
        popover_anchor,
        active_cell: if title_editing {
            Some(super::DatabaseActiveCellLayout {
                rect: title_hit_rect,
                scrolls_x: false,
                cell: None,
                rich_hit: None,
            })
        } else {
            active_cell
        },
        overflow_tabs,
        view_tabs_scroll_px,
        view_tabs_max_scroll_px,
        accessibility,
        snapshots,
    }
}
