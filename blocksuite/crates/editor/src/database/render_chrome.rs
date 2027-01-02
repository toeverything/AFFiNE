//! Database block view-tab strip chrome: view icon lookup, tab measurement/painting,
//! touch edge-fade helper, and desktop inline toolbar + `"N More"` overflow layout.

use std::rc::Rc;

use blocksuite_playground_doc::read::{DatabaseView, DatabaseViewMode};
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineBaseline, InlineLayout, InlineStyle, layout_inline},
    i18n,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::render::{DatabasePrim, DbRenderCtx};
use super::view_tabs::{partition_desktop_view_tabs, tab_label_for};
use super::{
    DatabaseAuthoringHit, DatabaseHitKind, DatabaseHitTarget, InlineAxis, filter_sort_bar, row_ops,
    view_tabs,
};

pub(super) struct MeasuredTab<'a> {
    pub view: &'a DatabaseView,
    pub is_active: bool,
    pub manage: bool,
    pub w: f32,
    pub layout: Rc<InlineLayout>,
}

pub(super) struct DesktopTabsLayout {
    pub inline_toolbar_anchor: Option<FlowRect>,
    pub more_views_anchor: Option<FlowRect>,
    pub wrap_toolbar_below: bool,
    pub overflow_tabs: Vec<usize>,
}

pub(super) fn view_icon_name(mode: &DatabaseViewMode) -> &'static str {
    match mode {
        DatabaseViewMode::Table => icons::DATABASE_TABLE_VIEW.name,
        DatabaseViewMode::Kanban => icons::DATABASE_KANBAN_VIEW.name,
        DatabaseViewMode::Calendar => icons::TODAY.name,
        DatabaseViewMode::Unknown(_) => icons::VIEW.name,
    }
}

fn clip_rect_x(rect: FlowRect, clip: Option<FlowRect>) -> FlowRect {
    match clip {
        Some(c) => {
            let x0 = rect.x.max(c.x);
            let x1 = rect.right().min(c.right());
            FlowRect::new(x0, rect.y, (x1 - x0).max(0.0), rect.h)
        }
        None => rect,
    }
}

fn fill_quad(rect: FlowRect, fill: ui::Hsla, radius: f32) -> DatabasePrim {
    DatabasePrim::Quad {
        rect,
        fill: Some(fill),
        border: None,
        radius,
        dashed: false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_edge_fade(
    axis: InlineAxis,
    start_x: f32,
    y: f32,
    step_w: f32,
    tab_h: f32,
    strip_left: f32,
    strip_right: f32,
    bg: ui::Hsla,
    alphas: &[f32],
    prims: &mut Vec<DatabasePrim>,
) {
    for (i, &alpha) in alphas.iter().enumerate() {
        let rx = start_x + i as f32 * step_w;
        if rx >= strip_left - 0.5 && rx + step_w <= strip_right + 0.5 {
            prims.push(fill_quad(
                axis.map_rect(FlowRect::new(rx, y, step_w, tab_h)),
                bg.opacity(alpha),
                0.0,
            ));
        }
    }
}

pub(super) fn measure_view_tabs<'a>(
    ctx: &DbRenderCtx<'_>,
    active_view: &'a DatabaseView,
    views_to_show: &[&'a DatabaseView],
    tab_h: f32,
    max_tab_w: f32,
) -> Vec<MeasuredTab<'a>> {
    let mut measured_tabs = Vec::with_capacity(views_to_show.len());
    for &view in views_to_show {
        let is_active = view.id == active_view.id;
        let label = tab_label_for(view, ctx.locale);
        let tab_ink = if is_active {
            ctx.palette.text_primary
        } else {
            ctx.palette.text_secondary
        };
        let tab_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, tab_ink);
        let measured = layout_inline(
            label,
            &tab_style,
            f32::MAX,
            tab_h,
            InlineBaseline::Of(&tab_style),
            InlineAlign::Left,
            ctx.window,
        );
        let manage = is_active && !ctx.mobile_readonly && !ctx.data.views.is_empty();
        let tab_w = (measured.content_width().ceil() + 34.0).clamp(64.0, max_tab_w);
        let text_w = (tab_w - 34.0).max(1.0);
        let layout = if measured.content_width() <= text_w + 0.25 {
            Rc::new(measured)
        } else {
            ctx.truncate_text(label, tab_style, text_w, tab_h).1
        };
        measured_tabs.push(MeasuredTab {
            view,
            is_active,
            manage,
            w: tab_w,
            layout,
        });
    }
    measured_tabs
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_view_tab(
    ctx: &DbRenderCtx<'_>,
    axis: InlineAxis,
    tab: &MeasuredTab<'_>,
    logical_x: f32,
    row_y: f32,
    tab_h: f32,
    hover_filled: ui::Hsla,
    clip_strip: Option<FlowRect>,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
) {
    let visual_rect = axis.map_rect(FlowRect::new(logical_x, row_y, tab.w, tab_h));
    if let Some(clip) = clip_strip
        && (visual_rect.right() <= clip.x || visual_rect.x >= clip.right())
    {
        return;
    }
    let draw_rect = clip_rect_x(visual_rect, clip_strip);
    if tab.is_active {
        prims.push(fill_quad(draw_rect, hover_filled, 4.0));
    }
    let (inset, icon_size) = if tab.manage { (3.0, 12.0) } else { (8.0, 14.0) };
    let icon_x = if ctx.direction.is_rtl() {
        visual_rect.right() - inset - icon_size
    } else {
        visual_rect.x + inset
    };
    if clip_strip.is_none_or(|c| icon_x >= c.x && icon_x + icon_size <= c.right()) {
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                icon_x,
                visual_rect.y + (tab_h - icon_size) * 0.5,
                icon_size,
                icon_size,
            ),
            icon: IconPaint::named(view_icon_name(&tab.view.mode)),
            color: if tab.is_active {
                ctx.palette.text_primary
            } else {
                ctx.palette.icon
            },
        });
    }
    let text_inset = if tab.manage {
        17.0
    } else if ctx.direction.is_rtl() {
        8.0
    } else {
        26.0
    };
    let text_x = visual_rect.x + text_inset;
    let text_w = (visual_rect.w - 34.0).max(1.0);
    if tab.manage {
        view_tabs::render_more_icon(
            visual_rect,
            clip_strip,
            ctx.direction,
            ctx.palette.icon,
            prims,
        );
    }
    let text_clip = clip_rect_x(
        FlowRect::new(text_x, visual_rect.y, text_w, tab_h),
        clip_strip,
    );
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
}

/// Lay out Desktop view tabs, inline filter/sort triggers, `"N More"` overflow, and add-view.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_desktop_view_tabs(
    ctx: &DbRenderCtx<'_>,
    active_view: &DatabaseView,
    axis: InlineAxis,
    measured_tabs: &[MeasuredTab<'_>],
    y: f32,
    tab_h: f32,
    tab_gap: f32,
    strip_left: f32,
    strip_right: f32,
    hover_filled: ui::Hsla,
    writable: bool,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> DesktopTabsLayout {
    let strip_w = (strip_right - strip_left).max(1.0);
    let mut inline_tool_prims = Vec::new();
    let mut inline_tool_hits = Vec::new();
    let (tools_w, anchor) = filter_sort_bar::render_inline_toolbar_triggers(
        ctx,
        active_view,
        y,
        tab_h,
        strip_right,
        writable,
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
    let wrap_toolbar_below =
        tools_w > 0.0 && (ctx.width <= 342.0 || strip_w < tools_w + active_w + more_reserve + 12.0);
    let tabs_right = if !wrap_toolbar_below && tools_w > 0.0 {
        (strip_right - tools_w - 12.0).max(strip_left + 72.0)
    } else {
        strip_right
    };
    let tab_widths: Vec<f32> = measured_tabs.iter().map(|t| t.w).collect();
    let (visible_tabs, overflow_tabs) =
        partition_desktop_view_tabs(&tab_widths, active_idx, tabs_right - strip_left, tab_gap);
    let mut cursor = strip_left;
    let tab_clip = axis.map_rect(FlowRect::new(strip_left, y, tabs_right - strip_left, tab_h));
    for idx in visible_tabs {
        let tab = &measured_tabs[idx];
        emit_view_tab(
            ctx,
            axis,
            tab,
            cursor,
            y,
            tab_h,
            hover_filled,
            Some(tab_clip),
            prims,
            hits,
        );
        cursor += tab.w + tab_gap;
    }
    let mut inline_toolbar_anchor = None;
    if !wrap_toolbar_below {
        inline_toolbar_anchor = anchor;
        prims.extend(inline_tool_prims);
        authoring_hits.extend(inline_tool_hits);
    }
    let mut more_views_anchor = None;
    if !overflow_tabs.is_empty() {
        let more_label = i18n::editor_database_view_tabs_more(ctx.locale, &overflow_tabs.len());
        let more_w = 68.0_f32.min((tabs_right - cursor).max(52.0));
        let more_x = cursor.min((tabs_right - more_w).max(strip_left));
        let more_rect = axis.map_rect(FlowRect::new(more_x, y, more_w, tab_h));
        more_views_anchor = Some(more_rect);
        if ctx.ui_state.more_views_open {
            prims.push(fill_quad(more_rect, hover_filled, 4.0));
        }
        let more_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            500.0,
            ctx.palette.text_secondary,
        );
        let more_layout = Rc::new(layout_inline(
            &more_label,
            &more_style,
            (more_w - 12.0).max(1.0),
            tab_h,
            InlineBaseline::Of(&more_style),
            InlineAlign::Center,
            ctx.window,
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
    if writable {
        row_ops::push_add_view_button(
            axis,
            cursor,
            y,
            tab_h,
            tabs_right,
            ctx.palette.icon,
            prims,
            authoring_hits,
        );
    }
    DesktopTabsLayout {
        inline_toolbar_anchor,
        more_views_anchor,
        wrap_toolbar_below,
        overflow_tabs,
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn database_tabs_use_registered_view_icons() {
        for (mode, icon) in [
            (DatabaseViewMode::Table, icons::DATABASE_TABLE_VIEW),
            (DatabaseViewMode::Kanban, icons::DATABASE_KANBAN_VIEW),
            (DatabaseViewMode::Calendar, icons::TODAY),
            (DatabaseViewMode::Unknown("other".into()), icons::VIEW),
        ] {
            assert_eq!(icons::icon_by_name(view_icon_name(&mode)), Some(&icon));
        }
    }
}

#[cfg(test)]
mod view_bar_tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{DatabaseData, RichText};
    use ui::{AppContext as _, Application, Direction, HeadlessPlatform, WindowOptions};

    use crate::{
        block_flow::FormFactor,
        database::{
            DatabaseAuthoringHitKind as Hit, DatabaseUiState, layout_database_block_cached,
            view_tabs::default_table_view,
        },
        i18n::Locale,
        theme::PlaygroundTheme,
    };

    fn data(views: usize) -> DatabaseData {
        DatabaseData {
            title: RichText::default(),
            columns: Vec::new(),
            rows: Vec::new(),
            views: (0..views)
                .map(|i| {
                    let mut view = default_table_view(Locale::En);
                    view.id = format!("view-{i}");
                    view
                })
                .collect(),
            cells: BTreeMap::new(),
        }
    }

    #[test]
    fn writable_view_bars_show_new_record_on_desktop_and_add_view_on_phone() {
        let titles = BTreeMap::new();
        let app = Application::with_platform(HeadlessPlatform::new(900, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        // (form factor, width, views, mobile read-only, write read-only, `New Record`, `+`).
        // The 340 px desktop wraps the tools below the tabs, and twelve phone tabs scroll the
        // strip to its end, where the `+` sits.
        let cases = [
            (FormFactor::Desktop, 860.0, 1, false, false, true, true),
            (FormFactor::Desktop, 340.0, 1, false, false, true, true),
            (FormFactor::Desktop, 860.0, 1, false, true, false, false),
            (FormFactor::Desktop, 860.0, 1, true, false, false, false),
            (FormFactor::Phone, 390.0, 1, false, false, false, true),
            (FormFactor::Phone, 375.5, 12, false, false, false, true),
            (FormFactor::Phone, 390.0, 1, false, true, false, false),
            (FormFactor::Phone, 390.0, 1, true, false, false, false),
        ];
        let ui_state = DatabaseUiState {
            view_tabs_scroll_px: 10_000.0,
            ..Default::default()
        };
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                for (form_factor, width, views, mobile_readonly, write_readonly, new_record, add) in
                    cases
                {
                    let out = layout_database_block_cached(
                        &data(views),
                        &[],
                        &ui_state,
                        width,
                        PlaygroundTheme::Light,
                        Direction::Ltr,
                        Locale::En,
                        form_factor,
                        mobile_readonly,
                        write_readonly,
                        false,
                        0,
                        &|_| 0,
                        &titles,
                        window,
                        None,
                    );
                    let has = |kind: Hit| out.authoring_hits.iter().any(|hit| hit.kind == kind);
                    let case = format!(
                        "{form_factor:?} {width} {views} views, read-only {mobile_readonly} {write_readonly}"
                    );
                    assert_eq!(has(Hit::ToolbarNewRecord), new_record, "{case}");
                    assert_eq!(has(Hit::AddView), add, "{case}");
                }
            })
            .unwrap()
        });
    }
}
