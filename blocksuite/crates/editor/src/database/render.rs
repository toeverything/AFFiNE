//! Shared database block header (title, view tabs, mobile read-only notice) and view dispatcher.

use std::{collections::BTreeMap, rc::Rc};

use blocksuite_playground_doc::read::{DatabaseData, DatabaseView, DatabaseViewMode};
use ui::Window;
use ui_tokens::icons;

use crate::{
    block_flow::{
        CodeScroll, FlowRect, InlineAlign, InlineBaseline, InlineLayout, InlineStyle, layout_inline,
    },
    theme::{FONT_SANS, IconPaint, PlaygroundTheme, TYPOGRAPHY},
};

pub(super) use super::render_types::DbRenderCtx;
pub use super::render_types::{DatabaseLayoutOutput, DatabasePrim};
use super::view_tabs::{partition_desktop_view_tabs, tab_label_for};
use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseHitTarget,
    DatabasePopoverAnchor, DatabaseUiState, InlineAxis, MOBILE_DATABASE_READONLY_NOTICE,
    filter_search_and_sort_view_rows, filter_sort_bar, render_calendar, render_kanban,
    render_table, render_table_parts, table_selection,
};

fn view_icon_name(mode: &DatabaseViewMode) -> &'static str {
    match mode {
        DatabaseViewMode::Table => icons::DATABASE_TABLE_VIEW.name,
        DatabaseViewMode::Kanban => icons::GROUPING.name,
        DatabaseViewMode::Calendar => icons::TODAY.name,
        DatabaseViewMode::Unknown(_) => icons::VIEW.name,
    }
}

/// Lay out an `affine:database` block with its header, view-switcher tabs, optional mobile
/// read-only banner, and active view (`Table`, `Kanban`, or `Calendar`).
#[allow(clippy::too_many_arguments)]
pub fn layout_database_block(
    data: &DatabaseData,
    ui_state: &DatabaseUiState,
    width: f32,
    theme: PlaygroundTheme,
    direction: ui::Direction,
    form_factor: crate::block_flow::FormFactor,
    mobile_readonly: bool,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
    window: &Window,
) -> DatabaseLayoutOutput {
    let palette = theme.palette();
    let axis = InlineAxis::new(direction, width);
    let mut prims = Vec::new();
    let mut hits = Vec::new();

    let fallback_view = super::view_tabs::default_table_view();
    let active_view =
        super::view_tabs::active_render_view(data, ui_state.active_view_id.as_deref())
            .unwrap_or(&fallback_view);

    let title_rect = FlowRect::new(0.0, 8.0, width, 28.0);
    let title_text = super::title::display_text(&data.title.plain);
    let title_align = super::title::text_align(direction);
    let title_editing = ui_state.authoring.title_editing && !mobile_readonly;
    if !title_editing {
        super::title::paint_title(
            title_text,
            title_rect,
            title_align,
            &palette,
            window,
            &mut prims,
        );
    }
    let mut y = 40.0_f32;
    // 2. View switcher tabs (single-row horizontal scroll on Phone/Tablet with fade hint;
    //    inline + `"N More"` overflow dropdown on Desktop). Zero CRDT writeback.
    let views_to_show: Vec<&DatabaseView> = if data.views.is_empty() {
        vec![active_view]
    } else {
        data.views.iter().collect()
    };
    let is_touch = form_factor.is_touch_form_factor();
    let tab_h = if is_touch { 34.0_f32 } else { 28.0_f32 };
    let tab_gap = 4.0_f32;
    let strip_left = 8.0_f32;
    let strip_right = (width - 8.0).max(strip_left + 1.0);
    let strip_w = (strip_right - strip_left).max(1.0);
    let max_tab_w = (width - 16.0).clamp(64.0, 180.0);
    let hover_filled = theme
        .css_var("--affine-hover-color-filled")
        .unwrap_or(palette.hover);

    struct MeasuredTab<'a> {
        view: &'a DatabaseView,
        is_active: bool,
        manage: bool,
        w: f32,
        layout: Rc<InlineLayout>,
    }

    let base_ctx = DbRenderCtx {
        data,
        view: active_view,
        rows: &[],
        selectable_rows: &[],
        ui_state,
        theme,
        palette,
        direction,
        form_factor,
        width,
        mobile_readonly,
        now_ms,
        offset_at_ms,
        page_titles,
        window,
    };
    let mut measured_tabs = Vec::with_capacity(views_to_show.len());
    for view in &views_to_show {
        let is_active = view.id == active_view.id;
        let label = tab_label_for(view);
        let tab_ink = if is_active {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        let tab_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, tab_ink);
        let measured = layout_inline(
            label,
            &tab_style,
            f32::MAX,
            tab_h,
            InlineBaseline::Of(&tab_style),
            InlineAlign::Left,
            window,
        );
        let manage = is_active && !mobile_readonly && !data.views.is_empty();
        let tab_w = (measured.content_width().ceil() + 34.0).clamp(64.0, max_tab_w);
        let text_w = (tab_w - 34.0).max(1.0);
        let layout = if measured.content_width() <= text_w + 0.25 {
            Rc::new(measured)
        } else {
            base_ctx.truncate_text(label, tab_style, text_w, tab_h).1
        };
        measured_tabs.push(MeasuredTab {
            view,
            is_active,
            manage,
            w: tab_w,
            layout,
        });
    }

    let mut emit_tab =
        |tab: &MeasuredTab<'_>, logical_x: f32, row_y: f32, clip_strip: Option<FlowRect>| {
            let logical_rect = FlowRect::new(logical_x, row_y, tab.w, tab_h);
            let visual_rect = axis.map_rect(logical_rect);
            if let Some(clip) = clip_strip {
                if visual_rect.right() <= clip.x || visual_rect.x >= clip.right() {
                    return;
                }
            }
            let draw_rect = if let Some(clip) = clip_strip {
                let x0 = visual_rect.x.max(clip.x);
                let x1 = visual_rect.right().min(clip.right());
                FlowRect::new(x0, visual_rect.y, (x1 - x0).max(0.0), visual_rect.h)
            } else {
                visual_rect
            };
            if tab.is_active {
                prims.push(DatabasePrim::Quad {
                    rect: draw_rect,
                    fill: Some(hover_filled),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            let (inset, icon_size) = if tab.manage { (3.0, 12.0) } else { (8.0, 14.0) };
            let icon_x = if direction.is_rtl() {
                visual_rect.right() - inset - icon_size
            } else {
                visual_rect.x + inset
            };
            let icon_visible =
                clip_strip.is_none_or(|c| icon_x >= c.x && icon_x + icon_size <= c.right());
            if icon_visible {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(
                        icon_x,
                        visual_rect.y + (tab_h - icon_size) * 0.5,
                        icon_size,
                        icon_size,
                    ),
                    icon: IconPaint::named(view_icon_name(&tab.view.mode)),
                    color: if tab.is_active {
                        palette.text_primary
                    } else {
                        palette.icon
                    },
                });
            }
            let text_inset = if tab.manage {
                17.0
            } else if direction.is_rtl() {
                8.0
            } else {
                26.0
            };
            let text_x = visual_rect.x + text_inset;
            let text_w = (visual_rect.w - 34.0).max(1.0);
            if tab.manage {
                super::view_tabs::render_more_icon(
                    visual_rect,
                    clip_strip,
                    direction,
                    palette.icon,
                    &mut prims,
                );
            }
            let raw_clip = FlowRect::new(text_x, visual_rect.y, text_w, tab_h);
            let text_clip = if let Some(clip) = clip_strip {
                let cx0 = raw_clip.x.max(clip.x);
                let cx1 = raw_clip.right().min(clip.right());
                FlowRect::new(cx0, raw_clip.y, (cx1 - cx0).max(0.0), raw_clip.h)
            } else {
                raw_clip
            };
            if text_clip.w > 1.0 {
                prims.push(DatabasePrim::Text {
                    x: text_x,
                    y: visual_rect.y,
                    layout: tab.layout.clone(),
                    clip: Some(text_clip),
                });
            }
            hits.push(DatabaseHitTarget {
                rect: draw_rect,
                kind: DatabaseHitKind::SwitchView {
                    view_id: tab.view.id.clone(),
                },
                scrolls_x: false,
            });
        };

    let mut authoring_hits = Vec::new();
    if !mobile_readonly {
        authoring_hits.push(DatabaseAuthoringHit {
            rect: title_rect,
            kind: DatabaseAuthoringHitKind::EditDatabaseTitle,
            scrolls_x: false,
        });
    }
    let mut inline_toolbar_anchor: Option<FlowRect> = None;
    let mut more_views_anchor: Option<FlowRect> = None;
    let mut wrap_toolbar_below = false;
    let mut overflow_tabs: Vec<usize> = Vec::new();
    let mut view_tabs_scroll_px = 0.0_f32;
    let mut view_tabs_max_scroll_px = 0.0_f32;
    if is_touch {
        // Phone / Tablet: single-row horizontal scroll strip with clean clipping;
        // auto-scroll into view runs only when `reveal_active_tab` is set by a view switch
        // so manual horizontal scrolling can freely browse distant inactive tabs.
        const FADE_STEP_W: f32 = 2.0;
        const FADE_STEPS: usize = 4;
        const FADE_W: f32 = FADE_STEP_W * FADE_STEPS as f32;
        let total_w: f32 = measured_tabs.iter().map(|t| t.w).sum::<f32>()
            + measured_tabs.len().saturating_sub(1) as f32 * tab_gap;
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
                    let tab_end = tab_offset + tab.w;
                    if tab_end + right_pad > scroll_x + strip_w {
                        scroll_x = (tab_end + right_pad - strip_w).clamp(0.0, max_scroll);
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
        let snapped_scroll_x = crate::scroll::snap_device_pixel(scroll_x, window.scale_factor());
        let clip_rect = axis.map_rect(FlowRect::new(strip_left, y, strip_w, tab_h));
        let mut cursor = strip_left - snapped_scroll_x;
        let mut active_bounds: Option<(f32, f32)> = None;
        for tab in &measured_tabs {
            let tab_right = cursor + tab.w;
            if tab.is_active {
                active_bounds = Some((cursor, tab_right));
            }
            if tab_right > strip_left + 1.0 && cursor < strip_right - 1.0 {
                emit_tab(tab, cursor, y, Some(clip_rect));
            }
            cursor += tab.w + tab_gap;
        }
        let right_overlaps_active =
            active_bounds.is_some_and(|(l, r)| r > strip_right - FADE_W && l < strip_right);
        let left_overlaps_active =
            active_bounds.is_some_and(|(l, r)| l < strip_left + FADE_W && r > strip_left);
        if max_scroll - scroll_x > FADE_W && !right_overlaps_active {
            for (i, a) in [0.15_f32, 0.38, 0.65, 0.88].into_iter().enumerate() {
                let rx = strip_right - FADE_STEP_W * (FADE_STEPS - i) as f32;
                if rx >= strip_left {
                    prims.push(DatabasePrim::Quad {
                        rect: axis.map_rect(FlowRect::new(rx, y, FADE_STEP_W, tab_h)),
                        fill: Some(palette.background.opacity(a)),
                        border: None,
                        radius: 0.0,
                        dashed: false,
                    });
                }
            }
        }
        if scroll_x > FADE_W && !left_overlaps_active {
            for (i, a) in [0.88_f32, 0.65, 0.38, 0.15].into_iter().enumerate() {
                let rx = strip_left + i as f32 * FADE_STEP_W;
                if rx + FADE_STEP_W <= strip_right {
                    prims.push(DatabasePrim::Quad {
                        rect: axis.map_rect(FlowRect::new(rx, y, FADE_STEP_W, tab_h)),
                        fill: Some(palette.background.opacity(a)),
                        border: None,
                        radius: 0.0,
                        dashed: false,
                    });
                }
            }
        }
    } else {
        // Keep the separate tool row on narrow desktop pages. On wider pages the active tab and
        // the overflow button share a row with the tools when they fit.
        let mut inline_tool_prims = Vec::new();
        let mut inline_tool_hits = Vec::new();
        let (tools_w, anchor) = filter_sort_bar::render_inline_toolbar_triggers(
            &base_ctx,
            active_view,
            y,
            tab_h,
            strip_right,
            &mut inline_tool_prims,
            &mut inline_tool_hits,
        );
        let active_idx = measured_tabs.iter().position(|t| t.is_active).unwrap_or(0);
        let active_w = measured_tabs.get(active_idx).map_or(72.0, |t| t.w);
        let more_reserve = if measured_tabs.len() > 1 {
            68.0 + tab_gap
        } else {
            0.0
        };
        let min_inline_tabs_w = active_w + more_reserve + 12.0;
        if tools_w > 0.0 && (width <= 342.0 || strip_w < tools_w + min_inline_tabs_w) {
            wrap_toolbar_below = true;
        }
        let tabs_right = if !wrap_toolbar_below && tools_w > 0.0 {
            (strip_right - tools_w - 12.0).max(strip_left + 72.0)
        } else {
            strip_right
        };
        let tab_widths: Vec<f32> = measured_tabs.iter().map(|t| t.w).collect();
        let (visible_tabs, over) =
            partition_desktop_view_tabs(&tab_widths, active_idx, tabs_right - strip_left, tab_gap);
        overflow_tabs = over;
        let mut cursor = strip_left;
        for idx in visible_tabs {
            let tab = &measured_tabs[idx];
            emit_tab(
                tab,
                cursor,
                y,
                Some(axis.map_rect(FlowRect::new(strip_left, y, tabs_right - strip_left, tab_h))),
            );
            cursor += tab.w + tab_gap;
        }
        if !wrap_toolbar_below {
            inline_toolbar_anchor = anchor;
            prims.extend(inline_tool_prims);
            authoring_hits.extend(inline_tool_hits);
        }
        if !overflow_tabs.is_empty() {
            let more_label = format!("{} More", overflow_tabs.len());
            let more_w = 68.0_f32.min((tabs_right - cursor).max(52.0));
            let more_x = cursor.min((tabs_right - more_w).max(strip_left));
            let more_rect = axis.map_rect(FlowRect::new(more_x, y, more_w, tab_h));
            more_views_anchor = Some(more_rect);
            if ui_state.more_views_open {
                prims.push(DatabasePrim::Quad {
                    rect: more_rect,
                    fill: Some(hover_filled),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            let more_style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                500.0,
                palette.text_secondary,
            );
            let more_layout = Rc::new(layout_inline(
                &more_label,
                &more_style,
                (more_w - 12.0).max(1.0),
                tab_h,
                InlineBaseline::Of(&more_style),
                InlineAlign::Center,
                window,
            ));
            prims.push(DatabasePrim::Text {
                x: more_rect.x + 6.0,
                y: more_rect.y,
                layout: more_layout,
                clip: Some(more_rect),
            });
            hits.push(DatabaseHitTarget {
                rect: more_rect,
                kind: DatabaseHitKind::ToggleMoreViews,
                scrolls_x: false,
            });
            cursor = more_x + more_w + tab_gap;
        }
        if !mobile_readonly {
            super::row_ops::push_add_view_button(
                axis,
                cursor,
                y,
                tab_h,
                tabs_right,
                palette.icon,
                &mut prims,
                &mut authoring_hits,
            );
        }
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
            MOBILE_DATABASE_READONLY_NOTICE,
            &notice_style,
            (banner_rect.w - 16.0).max(1.0),
            16.0,
            InlineBaseline::Of(&notice_style),
            title_align,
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

    let ctx = DbRenderCtx {
        rows: &ordered_rows,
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
        filter_sort_bar::render_view_toolbar(&ctx, active_view, y, &mut prims, &mut authoring_hits)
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
    let mut frozen = 0.0;
    let (
        content_h,
        content_max_x,
        view_prims,
        view_hits,
        view_auth_hits,
        view_popover_anchor,
        active_cell,
    ) = match active_view.mode {
        DatabaseViewMode::Table | DatabaseViewMode::Unknown(_) => {
            render_table::render_table_view(&ctx, table_groups, content_top, &mut frozen)
        }
        DatabaseViewMode::Kanban => render_kanban::render_kanban_view(&ctx, content_top),
        DatabaseViewMode::Calendar => {
            let (h, mx, vp, vh, vah, pa) = render_calendar::render_calendar_view(&ctx, content_top);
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

    prims.extend(view_prims);
    hits.extend(view_hits);
    authoring_hits.extend(view_auth_hits);

    let active_tab = super::view_tabs::view_menu_trigger(
        &hits,
        active_view,
        !mobile_readonly && !data.views.is_empty(),
        &mut authoring_hits,
    );
    let popover_anchor = if ui_state
        .authoring
        .view_menu
        .as_ref()
        .is_some_and(|menu| menu.settings)
    {
        toolbar_anchor.map(|rect| DatabasePopoverAnchor {
            rect,
            scrolls_x: false,
        })
    } else if ui_state.authoring.view_menu.is_some() {
        active_tab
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
    } else if let Some(
        panel @ (super::ActiveToolbarPanel::NewView | super::ActiveToolbarPanel::AddGroup),
    ) = ui_state.authoring.toolbar_panel
    {
        let trigger = match panel {
            super::ActiveToolbarPanel::NewView => super::DatabaseAuthoringHitKind::AddView,
            _ => super::DatabaseAuthoringHitKind::View(super::DatabaseViewAction::OpenAddGroup),
        };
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
                    DatabaseHitKind::AddRow
                        | DatabaseHitKind::ToggleGroup { .. }
                        | DatabaseHitKind::OpenRecord { .. }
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
    let code_scroll = (content_max_x > 0.0).then(|| CodeScroll {
        area: FlowRect::new(
            8.0 + frozen,
            content_top,
            (width - 16.0 - frozen).max(1.0),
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
        plain_parts.push(MOBILE_DATABASE_READONLY_NOTICE.to_string());
    }
    for row in &ordered_rows {
        let resolved_title = super::resolve_rich_text_plain(&row.title, page_titles);
        if !resolved_title.trim().is_empty() {
            plain_parts.push(resolved_title);
        }
    }

    DatabaseLayoutOutput {
        height: total_height,
        plain: plain_parts.join(" | "),
        prims,
        code_scroll,
        hits,
        authoring_hits,
        popover_anchor,
        active_cell: if title_editing {
            Some(super::DatabaseActiveCellLayout {
                rect: title_rect,
                scrolls_x: false,
                rich_hit: None,
            })
        } else {
            active_cell
        },
        overflow_tabs,
        view_tabs_scroll_px,
        view_tabs_max_scroll_px,
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn database_tabs_use_registered_view_icons() {
        for (mode, icon) in [
            (DatabaseViewMode::Table, icons::DATABASE_TABLE_VIEW),
            (DatabaseViewMode::Kanban, icons::GROUPING),
            (DatabaseViewMode::Calendar, icons::TODAY),
            (DatabaseViewMode::Unknown("other".into()), icons::VIEW),
        ] {
            assert_eq!(icons::icon_by_name(view_icon_name(&mode)), Some(&icon));
        }
    }
}
