//! Sub-popovers anchored horizontally to their respective trigger button on
//! `chrome.edgeless_element_toolbar`: line-width rail, font-size dropdown, `4×2` Align grid +
//! Auto arrange, Shape type picker, Connector mode/caps, Text align, Mindmap style/layout,
//! and dispatch to `more_menu`, `note_style_panel`, and `media_toolbar`.

use blocksuite_playground_doc::read::{
    ConnectorMode, EndpointStyle, MindmapLayoutType, MindmapStyle, TextAlign,
};
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, canvas, div,
    prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    edgeless::toolbar::mindmap_menu::{
        MINDMAP_PREVIEW_SIZE, MINDMAP_STYLES, mindmap_style_preview,
    },
    i18n::{Key, Locale},
    overlays::{Placement, text_align_icon},
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessElementAction, EdgelessElementToolbarHost, ElementSubMenu,
    ElementToolbarSummary, ShapePreset,
    align_and_pickers::{
        build_align_grid_popover, build_font_size_dropdown, build_line_width_panel,
    },
    connector_endpoint_icon,
    floating_panel::{floating_popover, place_toolbar_popover},
    media_toolbar::build_media_menu,
    more_menu::build_more_menu,
    note_style_panel::{build_note_style_panel, build_scale_dropdown},
    rough_style_icon,
    widgets::attach_tooltip,
};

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
    const GAP: f32 = 4.0;
    const PAD: f32 = 6.0;
    let (button_width, button_height) = button_size;
    let available = (viewport_width - 20.0 - 2.0 * PAD - 2.0).max(button_width);
    let columns = (((available + GAP) / (button_width + GAP)).floor() as usize).min(items.len());
    let rows = items.len().div_ceil(columns);
    let sub_w = columns as f32 * (button_width + GAP) - GAP + 2.0 * PAD + 2.0;
    let sub_h = rows as f32 * (button_height + GAP) - GAP + 2.0 * PAD + 2.0;
    let rect = place_toolbar_popover(
        trigger_rect,
        (sub_w, sub_h),
        (viewport_width, viewport_height),
        Placement::Above,
    );
    let hover_bg = palette.hover;
    let mut sub = floating_popover(rect, palette, theme)
        .p(px(PAD))
        .flex()
        .when(rows > 1, |panel| panel.w(px(sub_w)).flex_wrap())
        .items_center()
        .gap(px(GAP))
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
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
                Some(ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu")),
            )
            .snapshot_text(label)
            .child(art);
        sub = sub.child(attach_tooltip(btn, label, palette));
    }
    (sub.into_any_element(), rect)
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
    more_bottom_bounds: (f32, Option<FlowRect>, Option<FlowRect>),
    is_touch: bool,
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
                    (viewport_width, viewport_height),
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
            more_bottom_bounds,
            is_touch,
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
            let sub_w = 3.0 * 28.0 + 2.0 * 4.0 + 14.0;
            let sub_h = 28.0 + 14.0;
            let rect = place_toolbar_popover(
                trigger_rect,
                (sub_w, sub_h),
                (viewport_width, viewport_height),
                Placement::Above,
            );
            let hover_bg = palette.hover;
            let mut sub = floating_popover(rect, palette, theme)
                .p(px(6.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .snapshot(
                    ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu"),
                    Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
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
                        ui::snap_id!("chrome.edgeless_element_toolbar.sub.ta_{id}"),
                        Some(ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu")),
                    )
                    .snapshot_text(label)
                    .child(text_align_icon(align, col));
                sub = sub.child(attach_tooltip(btn, label, palette));
            }
            Some((sub.into_any_element(), rect))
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
    let rect = place_toolbar_popover(
        trigger_rect,
        (sub_w, sub_h),
        (viewport_width, viewport_height),
        Placement::Above,
    );
    let mut sub = floating_popover(rect, palette, theme)
        .p(px(5.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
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
                    Some(ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu")),
                )
                .snapshot_text(label)
                .child(label),
        );
    }
    Some((sub.into_any_element(), rect))
}
