//! Multi-column dual-theme color palette popover with 1.5 px brand selection ring and
//! custom `#RRGGBB` input for `chrome.edgeless_element_toolbar`.

use blocksuite_playground_doc::read::StrokeStyle;
use ui::{
    AnyElement, BorderStyle, Bounds, ClickEvent, Context, Corners, Edges, FontWeight, MouseButton,
    SharedString, canvas, div, point, prelude::*, px, size,
};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    overlays::{Placement, place_popover},
    theme::{Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    BRUSH_LINE_WIDTHS, EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessElementAction,
    EdgelessElementToolbarHost, ElementColorSlot, ElementToolbarSummary,
    color_value_matches_swatch, palette_for_slot, parse_custom_hex_color,
    widgets::{ColorDotTokens, isolate_floating_chrome, paint_color_dot, toolbar_chrome_tokens},
};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_color_picker_pill<V: EdgelessElementToolbarHost>(
    slot: ElementColorSlot,
    summary: &ElementToolbarSummary,
    authoring: &EdgelessAuthoringState,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let (swatches, cols) = palette_for_slot(slot, summary.is_note_fill, summary.is_shape_text);
    let paired = slot == ElementColorSlot::Fill && summary.has_shape_type;
    let slots: &[_] = if paired {
        &[ElementColorSlot::Fill, ElementColorSlot::Stroke]
    } else {
        std::slice::from_ref(&slot)
    };

    let (cell, gap) = (24.0, 4.0);
    const PAD: f32 = 8.0;
    const CUSTOM_ROW_H: f32 = 26.0;
    const CUSTOM_ROW_GAP: f32 = 8.0;

    let show_line_styles =
        paired || (slot == ElementColorSlot::Stroke && summary.has_connector_props);
    const LINE_STYLES_ROW_H: f32 = 24.0;
    const LINE_STYLES_DIVIDER_H: f32 = 0.5;
    const LINE_STYLES_EXTRA_H: f32 =
        2.0 * LINE_STYLES_ROW_H + LINE_STYLES_DIVIDER_H + 3.0 * CUSTOM_ROW_GAP;

    let rows = swatches.len().div_ceil(cols);
    let cols = cols.min(swatches.len());
    let grid_w = cols as f32 * cell + cols.saturating_sub(1) as f32 * gap;
    let grid_h = rows as f32 * cell + rows.saturating_sub(1) as f32 * gap;
    let sub_w = (grid_w + 2.0 * PAD + 2.0).max(176.0);
    let sub_h = grid_h
        + CUSTOM_ROW_GAP
        + CUSTOM_ROW_H
        + 2.0 * PAD
        + 1.0
        + if paired {
            let (stroke, cols) = palette_for_slot(ElementColorSlot::Stroke, false, false);
            let rows = stroke.len().div_ceil(cols) as f32;
            rows * (cell + gap) + 2.0 * (16.0 + CUSTOM_ROW_GAP)
        } else {
            0.0
        }
        + if show_line_styles {
            LINE_STYLES_EXTRA_H
        } else {
            0.0
        };

    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed_sub = place_popover(
        trigger_rect,
        (sub_w, sub_h),
        vp_rect,
        Placement::Above,
        8.0,
        10.0,
    );

    let hover_bg = palette.hover;
    let brand_col = palette.brand;
    let dot_tokens = ColorDotTokens::new(palette, theme);
    let mut sub = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed_sub.rect.x))
            .top(px(placed_sub.rect.y))
            .w(px(sub_w))
            .p(px(PAD))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .flex_col()
            .gap(px(CUSTOM_ROW_GAP)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar.color_picker",
        Some(EDGELESS_VIEWPORT_ID),
    );

    if show_line_styles {
        let mut style_row = div()
            .h(px(LINE_STYLES_ROW_H))
            .flex()
            .items_center()
            .gap(px(4.0));
        for (id, label, style) in [
            (
                "solid",
                Key::EditorElementToolbarBorderStyleSolid,
                StrokeStyle::Solid,
            ),
            (
                "dash",
                Key::EditorElementToolbarBorderStyleDash,
                StrokeStyle::Dash,
            ),
            (
                "none",
                Key::EditorElementToolbarBorderStyleNone,
                StrokeStyle::None,
            ),
        ] {
            let label = label.t(locale);
            let active = summary.stroke_style == style;
            let text_col = if active {
                brand_col
            } else {
                palette.text_primary
            };
            style_row = style_row.child(
                div()
                    .id(SharedString::from(format!("el-tb-conn-style-{id}")))
                    .flex_1()
                    .h(px(LINE_STYLES_ROW_H))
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
                        this.edgeless_element_action(
                            EdgelessElementAction::SetStrokeStyle(style),
                            window,
                            cx,
                        );
                    }))
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_element_toolbar.sub.style_{id}"),
                        Some("chrome.edgeless_element_toolbar.color_picker"),
                    )
                    .snapshot_text(label)
                    .child(label),
            );
        }
        let mut width_row = div()
            .h(px(LINE_STYLES_ROW_H))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0));
        let icon_col = palette.icon;
        for (idx, &w_val) in BRUSH_LINE_WIDTHS.iter().enumerate() {
            let active = (summary.stroke_width - w_val).abs() < 0.5;
            let dot_px = 4.5 + idx as f32 * 1.8;
            let w_int = w_val.round() as i32;
            width_row = width_row.child(
                div()
                    .id(SharedString::from(format!("el-tb-conn-lw-{w_int}")))
                    .w(px(24.0))
                    .h(px(24.0))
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
                            EdgelessElementAction::SetStrokeWidth(w_val),
                            window,
                            cx,
                        );
                    }))
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_element_toolbar.sub.lw_{w_int}"),
                        Some("chrome.edgeless_element_toolbar.color_picker"),
                    )
                    .snapshot_text(format_args!("{w_int}px"))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let cx_b =
                                    f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                                let cy_b = f32::from(bounds.origin.y)
                                    + f32::from(bounds.size.height) * 0.5;
                                let r = dot_px * 0.5;
                                window.paint_quad(
                                    ui::fill(
                                        Bounds::new(
                                            point(px(cx_b - r), px(cy_b - r)),
                                            size(px(dot_px), px(dot_px)),
                                        ),
                                        if active { brand_col } else { icon_col },
                                    )
                                    .corner_radii(px(r)),
                                );
                            },
                        )
                        .w(px(24.0))
                        .h(px(24.0)),
                    ),
            );
        }
        sub = sub
            .child(style_row)
            .child(width_row)
            .child(div().w_full().h(px(LINE_STYLES_DIVIDER_H)).bg(border_col));
    }

    for &slot in slots {
        let (swatches, cols) = palette_for_slot(slot, summary.is_note_fill, summary.is_shape_text);
        let (slot_tag, title, current_val) = match slot {
            ElementColorSlot::Fill => (
                "fill",
                Key::EditorElementToolbarFillColor,
                &summary.fill_color_value,
            ),
            ElementColorSlot::Stroke => (
                "stroke",
                Key::EditorElementToolbarStrokeColor,
                &summary.stroke_color_value,
            ),
            ElementColorSlot::Text => (
                "text",
                Key::EditorElementToolbarTextColor,
                &summary.text_color_value,
            ),
        };
        if paired {
            sub = sub.child(
                div()
                    .h(px(16.0))
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .text_color(palette.text_secondary)
                    .child(title.t(locale)),
            );
        }
        let mut grid = div().flex().flex_col().gap(px(gap));
        for row_chunk in swatches.chunks(cols) {
            let mut row = div().flex().items_center().gap(px(gap));
            for &swatch in row_chunk {
                let color = swatch.resolve_hsla(theme);
                let is_transparent = swatch.is_transparent();
                let ignore_alpha = slot == ElementColorSlot::Stroke && summary.is_highlighter_width;
                let selected = color_value_matches_swatch(current_val, swatch, theme, ignore_alpha);
                let wire_val = swatch.to_color_value();
                let el_id = SharedString::from(format!("el-tb-swatch-{slot_tag}-{}", swatch.key));
                row = row.child(
                    div()
                        .id(el_id)
                        .w(px(cell))
                        .h(px(cell))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.edgeless_element_action(
                                EdgelessElementAction::SetColor {
                                    slot,
                                    color: wire_val.clone(),
                                },
                                window,
                                cx,
                            );
                        }))
                        .snapshot(
                            ui::snap_id!(
                                "chrome.edgeless_element_toolbar.color.{slot_tag}.{}",
                                swatch.key
                            ),
                            Some("chrome.edgeless_element_toolbar.color_picker"),
                        )
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, _| {
                                    let w = f32::from(bounds.size.width);
                                    let h = f32::from(bounds.size.height);
                                    let cx_b = f32::from(bounds.origin.x) + w * 0.5;
                                    let cy_b = f32::from(bounds.origin.y) + h * 0.5;
                                    if selected {
                                        let ring = (cell - 3.0).min(23.0);
                                        window.paint_quad(ui::quad(
                                            Bounds::new(
                                                point(px(cx_b - ring * 0.5), px(cy_b - ring * 0.5)),
                                                size(px(ring), px(ring)),
                                            ),
                                            Corners::all(px(ring * 0.5)),
                                            ui::transparent_black(),
                                            Edges::all(px(1.5)),
                                            brand_col,
                                            BorderStyle::Solid,
                                        ));
                                    }
                                    paint_color_dot(
                                        bounds,
                                        16.0,
                                        color,
                                        is_transparent,
                                        dot_tokens,
                                        window,
                                    );
                                },
                            )
                            .w(px(cell))
                            .h(px(cell)),
                        ),
                );
            }
            grid = grid.child(row);
        }
        sub = sub.child(grid);
    }

    // Custom `#RRGGBB` input row.
    let parsed_custom = parse_custom_hex_color(&authoring.custom_color_hex);
    let preview_hsla = parsed_custom
        .as_deref()
        .and_then(|hex| theme.css_color(hex))
        .unwrap_or_else(|| match slot {
            ElementColorSlot::Fill => summary.fill_color,
            ElementColorSlot::Stroke => summary.stroke_color,
            ElementColorSlot::Text => summary.text_color,
        });
    let editing = authoring.custom_color_editing;
    let display_hex = if authoring.custom_color_hex.is_empty() {
        "#RRGGBB".to_string()
    } else if editing {
        format!("{}|", authoring.custom_color_hex)
    } else {
        authoring.custom_color_hex.clone()
    };
    let input_text_col = if authoring.custom_color_hex.is_empty() {
        palette.text_secondary
    } else {
        palette.text_primary
    };
    let input_border = if editing { brand_col } else { border_col };
    let can_apply = parsed_custom.is_some();

    let custom_row = div()
        .h(px(CUSTOM_ROW_H))
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let side = 16.0_f32;
                    let cx_b = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                    let cy_b = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                    window.paint_quad(ui::quad(
                        Bounds::new(
                            point(px(cx_b - side * 0.5), px(cy_b - side * 0.5)),
                            size(px(side), px(side)),
                        ),
                        Corners::all(px(side * 0.5)),
                        preview_hsla,
                        Edges::all(px(1.0)),
                        border_col,
                        BorderStyle::Solid,
                    ));
                },
            )
            .w(px(18.0))
            .h(px(18.0)),
        )
        .child(
            div()
                .id("el-tb-custom-hex-input")
                .flex_1()
                .h(px(24.0))
                .px(px(6.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(input_border)
                .flex()
                .items_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .text_color(input_text_col)
                .cursor(ui::CursorStyle::IBeam)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(
                            EdgelessElementAction::BeginCustomColorInput,
                            window,
                            cx,
                        );
                    }),
                )
                .snapshot(
                    "chrome.edgeless_element_toolbar.custom_color_input",
                    Some("chrome.edgeless_element_toolbar.color_picker"),
                )
                .snapshot_text(&display_hex)
                .child(display_hex),
        )
        .child(
            div()
                .id("el-tb-custom-hex-apply")
                .px(px(8.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if can_apply {
                    brand_col
                } else {
                    palette.text_secondary
                })
                .when(can_apply, |el| el.bg(brand_col.opacity(0.14)))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(
                            EdgelessElementAction::ApplyCustomColor(slot),
                            window,
                            cx,
                        );
                    }),
                )
                .snapshot(
                    "chrome.edgeless_element_toolbar.custom_color_apply",
                    Some("chrome.edgeless_element_toolbar.color_picker"),
                )
                .snapshot_text(Key::EditorCommonApply.t(locale))
                .child(Key::EditorCommonApply.t(locale)),
        );

    sub = sub.child(custom_row);
    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    (sub.into_any_element(), placed_sub.rect)
}
