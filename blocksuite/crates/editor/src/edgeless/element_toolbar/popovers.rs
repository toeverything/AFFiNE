//! Sub-popovers anchored horizontally to their respective trigger button on
//! `chrome.edgeless_element_toolbar`: line-width rail, font-size dropdown, `4×2` Align grid +
//! Auto arrange, Shape type picker, Connector mode/caps, Text align, Mindmap style/layout,
//! and dispatch to `more_menu`, `note_style_panel`, and `media_toolbar`.

use blocksuite_playground_doc::read::{
    ConnectorMode, EndpointStyle, MindmapLayoutType, MindmapStyle, TextAlign,
};
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, canvas, div, point,
    prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    edgeless::toolbar::mindmap_menu::{
        MINDMAP_PREVIEW_SIZE, MINDMAP_STYLES, mindmap_style_preview,
    },
    i18n::{Key, Locale},
    overlays::{PlacedPopover, Placement, place_popover, text_align_icon},
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessCamera, EdgelessElementAction,
    EdgelessElementToolbarHost, ElementSubMenu, ElementToolbarSummary, ShapePreset,
    SpatialItemKind,
    align_and_pickers::{
        build_align_grid_popover, build_font_size_dropdown, build_line_width_panel,
    },
    connector_endpoint_icon,
    media_toolbar::build_media_menu,
    more_menu::build_more_menu,
    note_style_panel::{build_note_style_panel, build_scale_dropdown},
    rough_style_icon,
    widgets::{attach_tooltip, isolate_floating_chrome, toolbar_chrome_tokens},
};

/// Place the floating toolbar with `top-start` horizontal alignment (or centered when `centered`),
/// flipping below when near the top edge and clearing any colliding Frame title pills.
pub(super) fn place_toolbar_rect(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    vp_origin: ui::Point<ui::Pixels>,
    anchor: FlowRect,
    bar_size: (f32, f32),
    vp_rect: FlowRect,
    centered: bool,
) -> PlacedPopover {
    let place = |a: FlowRect| -> PlacedPopover {
        let mut p = place_popover(a, bar_size, vp_rect, Placement::Above, 10.0, 10.0);
        if !centered {
            let max_x = (vp_rect.right() - bar_size.0 - 10.0).max(vp_rect.x + 10.0);
            p.rect.x = a.x.clamp(vp_rect.x + 10.0, max_x).round();
        }
        p
    };
    let placed = place(anchor);
    if let Some(clear_top) = frame_title_clear_top(authoring, camera, vp_origin, placed.rect)
        && clear_top < anchor.y
    {
        let lift = anchor.y - clear_top;
        let lifted = FlowRect::new(anchor.x, clear_top, anchor.w, anchor.h + lift);
        return place(lifted);
    }
    placed
}

/// Return the top edge to clear when a toolbar overlaps a Frame title or its top border.
pub(super) fn frame_title_clear_top(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    vp_origin: ui::Point<ui::Pixels>,
    rect: FlowRect,
) -> Option<f32> {
    let mut min_clear_y: Option<f32> = None;
    for item in authoring.painted_items.iter() {
        if item.kind != SpatialItemKind::Frame {
            continue;
        }
        let ftl = camera.world_to_screen(point(px(item.rect.x), px(item.rect.y)), vp_origin);
        let fbr = camera.world_to_screen(
            point(px(item.rect.right()), px(item.rect.bottom())),
            vp_origin,
        );
        let fx0 = f32::from(ftl.x);
        let fy0 = f32::from(ftl.y);
        let fx1 = f32::from(fbr.x);
        let mut clear_top = fy0;
        let mut collides =
            rect.x < fx1 && rect.right() > fx0 && rect.y < fy0 + 36.0 && rect.bottom() > fy0 - 4.0;
        if let Some(pill) = item.title_pill_rect {
            let ptl = camera.world_to_screen(point(px(pill.x), px(pill.y)), vp_origin);
            let pbr = camera.world_to_screen(point(px(pill.right()), px(pill.bottom())), vp_origin);
            let pill_top = f32::from(ptl.y);
            clear_top = clear_top.min(pill_top);
            let px0 = f32::from(ptl.x) - 2.0;
            let py0 = pill_top - 2.0;
            let px1 = f32::from(pbr.x) + 2.0;
            let py1 = f32::from(pbr.y) + 2.0;
            if rect.x < px1 && rect.right() > px0 && rect.y < py1 && rect.bottom() > py0 {
                collides = true;
            }
        }
        if collides {
            min_clear_y = Some(min_clear_y.map_or(clear_top, |cur| cur.min(clear_top)));
        }
    }
    min_clear_y
}

enum StripIcon {
    Glyph(&'static str),
    Mindmap(MindmapStyle),
}

#[allow(clippy::too_many_arguments)]
fn build_icon_strip_menu<V: EdgelessElementToolbarHost>(
    items: Vec<(
        &'static str,
        &'static str,
        StripIcon,
        bool,
        EdgelessElementAction,
    )>,
    button_size: (f32, f32),
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    const GAP: f32 = 4.0;
    const PAD: f32 = 6.0;
    let (button_width, button_height) = button_size;
    let available = (viewport_width - 20.0 - 2.0 * PAD - 2.0).max(button_width);
    let columns = (((available + GAP) / (button_width + GAP)).floor() as usize).min(items.len());
    let rows = items.len().div_ceil(columns);
    let sub_w = columns as f32 * (button_width + GAP) - GAP + 2.0 * PAD + 2.0;
    let sub_h = rows as f32 * (button_height + GAP) - GAP + 2.0 * PAD + 2.0;
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed = place_popover(
        trigger_rect,
        (sub_w, sub_h),
        vp_rect,
        Placement::Above,
        8.0,
        10.0,
    );
    let hover_bg = palette.hover;
    let mut sub = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .p(px(PAD))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .when(rows > 1, |panel| panel.w(px(sub_w)).flex_wrap())
            .items_center()
            .gap(px(GAP)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar.sub_menu",
        Some(EDGELESS_VIEWPORT_ID),
    );

    for (id, label, icon, active, action) in items {
        let icon_col = if active { palette.brand } else { palette.icon };
        let art = match icon {
            StripIcon::Glyph(name) => canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    IconPaint::named(name).paint(bounds, icon_col, window, cx);
                },
            )
            .size(px(20.0))
            .into_any_element(),
            StripIcon::Mindmap(style) => mindmap_style_preview(style, palette).into_any_element(),
        };
        let selected_bg = match icon {
            StripIcon::Glyph(_) => hover_bg,
            StripIcon::Mindmap(_) => palette.brand.opacity(0.14),
        };
        let btn = div()
            .id(SharedString::from(format!("el-tb-strip-{id}")))
            .w(px(button_width))
            .h(px(button_height))
            .flex_shrink(0.0)
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .when(active, |el| el.bg(selected_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.edgeless_element_action(action.clone(), window, cx);
            }))
            .snapshot(
                ui::snap_id!("chrome.edgeless_element_toolbar.sub.{id}"),
                Some("chrome.edgeless_element_toolbar.sub_menu"),
            )
            .snapshot_text(label)
            .child(art);
        sub = sub.child(attach_tooltip(btn, label, palette));
    }
    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    (sub.into_any_element(), placed.rect)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_sub_menu_pill<V: EdgelessElementToolbarHost>(
    menu: ElementSubMenu,
    summary: &ElementToolbarSummary,
    more_doc_actions: super::EdgelessMoreDocActions,
    can_reload_attachment: bool,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    window: &mut ui::Window,
    cx: &mut Context<V>,
) -> Option<(AnyElement, FlowRect)> {
    match menu {
        ElementSubMenu::FontFamily | ElementSubMenu::FontWeight => {
            summary.typography.as_ref().map(|style| {
                super::typography::build_font_menu(
                    menu,
                    style,
                    trigger_rect,
                    FlowRect::new(0.0, 0.0, viewport_width, viewport_height),
                    palette,
                    theme,
                    locale,
                    cx,
                )
            })
        }
        ElementSubMenu::More => Some(build_more_menu(
            summary,
            more_doc_actions,
            can_reload_attachment,
            trigger_rect,
            viewport_width,
            viewport_height,
            palette,
            theme,
            locale,
            cx,
        )),
        ElementSubMenu::NoteStyle | ElementSubMenu::NoteShadow if summary.has_note_shadow => {
            Some(build_note_style_panel(
                summary,
                trigger_rect,
                viewport_width,
                viewport_height,
                palette,
                theme,
                locale,
                window,
                cx,
            ))
        }
        ElementSubMenu::NoteScale if summary.has_note_shadow => Some(build_scale_dropdown(
            summary.note_scale,
            None,
            trigger_rect,
            viewport_width,
            viewport_height,
            palette,
            theme,
            window,
            cx,
        )),
        ElementSubMenu::MediaScale => summary.surface_block.as_ref().and_then(|sb| {
            let percent = sb.scale_percent?;
            Some(build_scale_dropdown(
                percent as f32 / 100.0,
                Some((&sb.block_id, percent)),
                trigger_rect,
                viewport_width,
                viewport_height,
                palette,
                theme,
                window,
                cx,
            ))
        }),
        ElementSubMenu::MediaStyle | ElementSubMenu::MediaView => {
            summary.surface_block.as_ref().map(|sb| {
                build_media_menu(
                    menu,
                    sb,
                    trigger_rect,
                    viewport_width,
                    viewport_height,
                    palette,
                    theme,
                    locale,
                    cx,
                )
            })
        }
        ElementSubMenu::LineWidth if summary.has_stroke_width => Some(build_line_width_panel(
            summary,
            trigger_rect,
            viewport_width,
            viewport_height,
            palette,
            theme,
            cx,
        )),
        ElementSubMenu::FontSize if summary.has_font_size => Some(build_font_size_dropdown(
            summary,
            trigger_rect,
            viewport_width,
            viewport_height,
            palette,
            theme,
            cx,
        )),
        ElementSubMenu::Align if summary.can_align => Some(build_align_grid_popover(
            summary,
            trigger_rect,
            viewport_width,
            viewport_height,
            palette,
            theme,
            locale,
            cx,
        )),
        ElementSubMenu::MindmapStyle => {
            let active = summary.mindmap.as_ref()?.style;
            let items = MINDMAP_STYLES
                .into_iter()
                .map(|(style, _, id, label)| {
                    (
                        id,
                        label.t(locale),
                        StripIcon::Mindmap(style),
                        active == style,
                        EdgelessElementAction::SetMindmapStyle(style),
                    )
                })
                .collect();
            Some(build_icon_strip_menu(
                items,
                MINDMAP_PREVIEW_SIZE,
                trigger_rect,
                viewport_width,
                viewport_height,
                palette,
                theme,
                cx,
            ))
        }
        ElementSubMenu::ShapeType if summary.has_shape_type => {
            let items = vec![
                (
                    "rect",
                    Key::EditorElementToolbarShapeRectangle.t(locale),
                    StripIcon::Glyph("SquareIcon"),
                    summary.shape_preset == ShapePreset::Rect,
                    EdgelessElementAction::SetShapeType(ShapePreset::Rect),
                ),
                (
                    "ellipse",
                    Key::EditorElementToolbarShapeEllipse.t(locale),
                    StripIcon::Glyph(ui_tokens::icons::ELLIPSE.name),
                    summary.shape_preset == ShapePreset::Ellipse,
                    EdgelessElementAction::SetShapeType(ShapePreset::Ellipse),
                ),
                (
                    "diamond",
                    Key::EditorElementToolbarShapeDiamond.t(locale),
                    StripIcon::Glyph("DiamondIcon"),
                    summary.shape_preset == ShapePreset::Diamond,
                    EdgelessElementAction::SetShapeType(ShapePreset::Diamond),
                ),
                (
                    "triangle",
                    Key::EditorElementToolbarShapeTriangle.t(locale),
                    StripIcon::Glyph("TriangleIcon"),
                    summary.shape_preset == ShapePreset::Triangle,
                    EdgelessElementAction::SetShapeType(ShapePreset::Triangle),
                ),
                (
                    "rounded_rect",
                    Key::EditorElementToolbarShapeRoundedRectangle.t(locale),
                    StripIcon::Glyph("RoundedRectangleIcon"),
                    summary.shape_preset == ShapePreset::RoundedRect,
                    EdgelessElementAction::SetShapeType(ShapePreset::RoundedRect),
                ),
            ];
            Some(build_icon_strip_menu(
                items,
                (28.0, 28.0),
                trigger_rect,
                viewport_width,
                viewport_height,
                palette,
                theme,
                cx,
            ))
        }
        ElementSubMenu::RoughStyle if summary.has_shape_type || summary.has_rough_style => {
            let items = vec![
                (
                    "general",
                    Key::EditorElementToolbarRoughGeneral.t(locale),
                    StripIcon::Glyph(rough_style_icon(false)),
                    !summary.scribbled,
                    EdgelessElementAction::SetRoughStyle(false),
                ),
                (
                    "scribbled",
                    Key::EditorElementToolbarRoughScribbled.t(locale),
                    StripIcon::Glyph(rough_style_icon(true)),
                    summary.scribbled,
                    EdgelessElementAction::SetRoughStyle(true),
                ),
            ];
            Some(build_icon_strip_menu(
                items,
                (28.0, 28.0),
                trigger_rect,
                viewport_width,
                viewport_height,
                palette,
                theme,
                cx,
            ))
        }
        ElementSubMenu::ConnectorCaps | ElementSubMenu::ConnectorEnd
            if summary.has_connector_props =>
        {
            let start = menu == ElementSubMenu::ConnectorCaps;
            let selected = if start {
                summary.front_endpoint
            } else {
                summary.rear_endpoint
            };
            let action: fn(EndpointStyle) -> EdgelessElementAction = if start {
                EdgelessElementAction::SetConnectorFrontEndpoint
            } else {
                EdgelessElementAction::SetConnectorRearEndpoint
            };
            let mut items = [
                (
                    "none",
                    Key::EditorElementToolbarEndpointNone,
                    EndpointStyle::None,
                ),
                (
                    "arrow",
                    Key::EditorElementToolbarEndpointArrow,
                    EndpointStyle::Arrow,
                ),
                (
                    "triangle",
                    Key::EditorElementToolbarEndpointTriangle,
                    EndpointStyle::Triangle,
                ),
                (
                    "circle",
                    Key::EditorElementToolbarEndpointCircle,
                    EndpointStyle::Circle,
                ),
                (
                    "diamond",
                    Key::EditorElementToolbarEndpointDiamond,
                    EndpointStyle::Diamond,
                ),
            ]
            .map(|(id, label, style)| {
                (
                    id,
                    label.t(locale),
                    StripIcon::Glyph(connector_endpoint_icon(style, start)),
                    selected == style,
                    action(style),
                )
            });
            if !start {
                items.reverse();
            }
            Some(build_icon_strip_menu(
                items.into(),
                (28.0, 28.0),
                trigger_rect,
                viewport_width,
                viewport_height,
                palette,
                theme,
                cx,
            ))
        }
        ElementSubMenu::ConnectorMode if summary.has_connector_props => {
            let items = vec![
                (
                    "curve",
                    Key::EditorEdgelessConnectorCurve.t(locale),
                    StripIcon::Glyph("ConnectorCIcon"),
                    summary.connector_mode == ConnectorMode::Curve,
                    EdgelessElementAction::SetConnectorMode(ConnectorMode::Curve),
                ),
                (
                    "elbowed",
                    Key::EditorEdgelessConnectorElbowed.t(locale),
                    StripIcon::Glyph("ConnectorEIcon"),
                    summary.connector_mode == ConnectorMode::Orthogonal,
                    EdgelessElementAction::SetConnectorMode(ConnectorMode::Orthogonal),
                ),
                (
                    "straight",
                    Key::EditorEdgelessConnectorStraight.t(locale),
                    StripIcon::Glyph("ConnectorLIcon"),
                    summary.connector_mode == ConnectorMode::Straight,
                    EdgelessElementAction::SetConnectorMode(ConnectorMode::Straight),
                ),
            ];
            Some(build_icon_strip_menu(
                items,
                (28.0, 28.0),
                trigger_rect,
                viewport_width,
                viewport_height,
                palette,
                theme,
                cx,
            ))
        }
        ElementSubMenu::TextAlign if summary.has_text_align => {
            let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
            let sub_w = 3.0 * 28.0 + 2.0 * 4.0 + 14.0;
            let sub_h = 28.0 + 14.0;
            let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
            let placed = place_popover(
                trigger_rect,
                (sub_w, sub_h),
                vp_rect,
                Placement::Above,
                8.0,
                10.0,
            );
            let hover_bg = palette.hover;
            let mut sub = isolate_floating_chrome(
                div()
                    .absolute()
                    .left(px(placed.rect.x))
                    .top(px(placed.rect.y))
                    .p(px(6.0))
                    .rounded(px(8.0))
                    .bg(panel_bg)
                    .border(px(0.5))
                    .border_color(border_col)
                    .flex()
                    .items_center()
                    .gap(px(4.0)),
            )
            .snapshot(
                "chrome.edgeless_element_toolbar.sub_menu",
                Some(EDGELESS_VIEWPORT_ID),
            );
            for (id, label, align) in [
                (
                    "left",
                    Key::EditorElementToolbarTextAlignMenuLeft,
                    TextAlign::Left,
                ),
                (
                    "center",
                    Key::EditorElementToolbarTextAlignMenuCenter,
                    TextAlign::Center,
                ),
                (
                    "right",
                    Key::EditorElementToolbarTextAlignMenuRight,
                    TextAlign::Right,
                ),
            ] {
                let label = label.t(locale);
                let active = summary.text_align == align;
                let col = if active { palette.brand } else { palette.icon };
                let btn = div()
                    .id(SharedString::from(format!("el-tb-ta-{id}")))
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .when(active, |el| el.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(
                            EdgelessElementAction::SetTextAlign(align),
                            window,
                            cx,
                        );
                    }))
                    .snapshot(
                        format_args!("chrome.edgeless_element_toolbar.sub.ta_{id}"),
                        Some("chrome.edgeless_element_toolbar.sub_menu"),
                    )
                    .snapshot_text(label)
                    .child(text_align_icon(align, col));
                sub = sub.child(attach_tooltip(btn, label, palette));
            }
            if !shadows.is_empty() {
                sub = sub.shadow(shadows.into());
            }
            Some((sub.into_any_element(), placed.rect))
        }
        _ => build_text_chip_submenu(
            menu,
            summary,
            trigger_rect,
            viewport_width,
            viewport_height,
            palette,
            theme,
            locale,
            cx,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_text_chip_submenu<V: EdgelessElementToolbarHost>(
    menu: ElementSubMenu,
    summary: &ElementToolbarSummary,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> Option<(AnyElement, FlowRect)> {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let hover_bg = palette.hover;
    let items: Vec<(&'static str, &'static str, bool, EdgelessElementAction)> = match menu {
        ElementSubMenu::MindmapLayout => {
            let mm = summary.mindmap.as_ref()?;
            let cur = mm.layout_type;
            vec![
                (
                    "left",
                    Key::EditorElementToolbarMindmapLayoutLeft.t(locale),
                    cur == MindmapLayoutType::Left,
                    EdgelessElementAction::SetMindmapLayout(MindmapLayoutType::Left),
                ),
                (
                    "balance",
                    Key::EditorElementToolbarMindmapLayoutRadial.t(locale),
                    cur == MindmapLayoutType::Balance,
                    EdgelessElementAction::SetMindmapLayout(MindmapLayoutType::Balance),
                ),
                (
                    "right",
                    Key::EditorElementToolbarMindmapLayoutRight.t(locale),
                    cur == MindmapLayoutType::Right,
                    EdgelessElementAction::SetMindmapLayout(MindmapLayoutType::Right),
                ),
            ]
        }
        _ => return None,
    };

    let btn_w = 54.0_f32;
    let sub_w = (items.len() as f32 * btn_w + items.len().saturating_sub(1) as f32 * 4.0 + 14.0)
        .min((viewport_width - 20.0).max(80.0));
    let sub_h = 36.0;
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed = place_popover(
        trigger_rect,
        (sub_w, sub_h),
        vp_rect,
        Placement::Above,
        8.0,
        10.0,
    );
    let mut sub = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .p(px(5.0))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .items_center()
            .gap(px(4.0)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar.sub_menu",
        Some(EDGELESS_VIEWPORT_ID),
    );
    for (id, label, active, action) in items {
        let text_col = if active {
            palette.brand
        } else {
            palette.text_primary
        };
        sub = sub.child(
            div()
                .id(SharedString::from(format!("el-tb-sub-{id}")))
                .px(px(6.0))
                .h(px(26.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_col)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when(active, |el| el.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if !active {
                        this.edgeless_element_action(action.clone(), window, cx);
                    }
                }))
                .snapshot(
                    ui::snap_id!("chrome.edgeless_element_toolbar.sub.{id}"),
                    Some("chrome.edgeless_element_toolbar.sub_menu"),
                )
                .snapshot_text(label)
                .child(label),
        );
    }
    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    Some((sub.into_any_element(), placed.rect))
}
