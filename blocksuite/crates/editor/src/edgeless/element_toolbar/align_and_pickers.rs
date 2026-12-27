//! Line-width rail, font-size dropdown, and `4×2` Align & Distribute + Auto-arrange popover
//! for `chrome.edgeless_element_toolbar`.

use ui::{
    AnyElement, Bounds, ClickEvent, Context, FontWeight, MouseButton, SharedString, canvas, div,
    point, prelude::*, px, size,
};

use ui_tokens::icons;

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    overlays::{Placement, chrome_border_color},
    theme::{Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    AlignOp, BRUSH_LINE_WIDTHS, EDGELESS_VIEWPORT_ID, EdgelessElementAction,
    EdgelessElementToolbarHost, ElementToolbarSummary, FONT_SIZE_LIST, HIGHLIGHTER_LINE_WIDTHS,
    floating_panel::{
        ChoiceActiveStyle, floating_popover, place_toolbar_popover, submenu_choice_row,
    },
    widgets::{BTN_SIZE, ICON_SIZE, attach_tooltip, token_icon},
};

fn line_widths(summary: &ElementToolbarSummary) -> &'static [f64] {
    if summary.is_highlighter_width {
        &HIGHLIGHTER_LINE_WIDTHS
    } else {
        &BRUSH_LINE_WIDTHS
    }
}

pub(super) fn inline_line_width_rail<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    palette: &Palette,
    cx: &mut Context<V>,
) -> (f32, AnyElement) {
    let cell = 24.0;
    let width = cell * line_widths(summary).len() as f32;
    let rail = div()
        .w(px(width))
        .flex_none()
        .flex()
        .items_center()
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.stroke_width"),
            Some(ui::snap_id!("chrome.edgeless_element_toolbar")),
        )
        .children(line_width_buttons(summary, cell, true, palette, cx));
    (width, rail.into_any_element())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_line_width_panel<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let widths = line_widths(summary);
    const CELL: f32 = 26.0;
    const GAP: f32 = 4.0;
    const PAD: f32 = 6.0;
    const READOUT_W: f32 = 38.0;
    let sub_w = widths.len() as f32 * CELL
        + widths.len().saturating_sub(1) as f32 * GAP
        + GAP
        + READOUT_W
        + 2.0 * PAD
        + 2.0;
    let sub_h = CELL + 2.0 * PAD + 2.0;
    let rect = place_toolbar_popover(
        trigger_rect,
        (sub_w, sub_h),
        (viewport_width, viewport_height),
        Placement::Above,
    );
    let mut sub = floating_popover(rect, palette, theme)
        .p(px(PAD))
        .flex()
        .items_center()
        .gap(px(GAP))
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );

    sub = sub.children(line_width_buttons(summary, CELL, false, palette, cx));

    let readout = format!("{}px", summary.stroke_width.round() as i32);
    sub = sub.child(
        div()
            .w(px(READOUT_W))
            .h(px(CELL))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_secondary)
            .child(readout),
    );

    (sub.into_any_element(), rect)
}

fn line_width_buttons<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    cell: f32,
    inline: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Vec<AnyElement> {
    let widths = line_widths(summary);
    let hover_bg = palette.hover;
    let brand = palette.brand;
    let icon_col = palette.icon;
    let rail_col = palette.border;

    let mut buttons = Vec::with_capacity(widths.len());
    for (idx, &w_val) in widths.iter().enumerate() {
        let active = (summary.stroke_width - w_val).abs() < 0.5;
        let dot_px = 5.0 + idx as f32 * 2.0;
        let w_int = w_val.round() as i32;
        let show_left_rail = idx > 0;
        let show_right_rail = idx + 1 < widths.len();
        let button = div()
            .id(SharedString::from(format!("el-tb-lw-{w_int}")))
            .w(px(cell))
            .h(px(cell))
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
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        let bw = f32::from(bounds.size.width);
                        let bh = f32::from(bounds.size.height);
                        let cx_b = ox + bw * 0.5;
                        let cy_b = oy + bh * 0.5;
                        if show_left_rail {
                            window.paint_quad(ui::fill(
                                Bounds::new(
                                    point(px(ox), px(cy_b - 0.75)),
                                    size(px(bw * 0.5), px(1.5)),
                                ),
                                rail_col,
                            ));
                        }
                        if show_right_rail {
                            window.paint_quad(ui::fill(
                                Bounds::new(
                                    point(px(cx_b), px(cy_b - 0.75)),
                                    size(px(bw * 0.5), px(1.5)),
                                ),
                                rail_col,
                            ));
                        }
                        let r = dot_px * 0.5;
                        window.paint_quad(
                            ui::fill(
                                Bounds::new(
                                    point(px(cx_b - r), px(cy_b - r)),
                                    size(px(dot_px), px(dot_px)),
                                ),
                                if active { brand } else { icon_col },
                            )
                            .corner_radii(px(r)),
                        );
                    },
                )
                .w(px(cell))
                .h(px(cell)),
            );
        let button = if inline {
            button.snapshot(
                ui::snap_id!("chrome.edgeless_element_toolbar.sub.lw_{w_int}"),
                Some(ui::snap_id!("chrome.edgeless_element_toolbar.stroke_width")),
            )
        } else {
            button.snapshot(
                ui::snap_id!("chrome.edgeless_element_toolbar.sub.lw_{w_int}"),
                Some(ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu")),
            )
        };
        buttons.push(
            button
                .snapshot_text(format_args!("{w_int}px"))
                .into_any_element(),
        );
    }
    buttons
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_font_size_dropdown<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    const ROW_H: f32 = 28.0;
    const GAP: f32 = 2.0;
    const PAD: f32 = 4.0;
    const SUB_W: f32 = 84.0;
    let sub_h = FONT_SIZE_LIST.len() as f32 * ROW_H
        + FONT_SIZE_LIST.len().saturating_sub(1) as f32 * GAP
        + 2.0 * PAD
        + 2.0;
    let rect = place_toolbar_popover(
        trigger_rect,
        (SUB_W, sub_h),
        (viewport_width, viewport_height),
        Placement::Above,
    );

    let mut sub = floating_popover(rect, palette, theme)
        .w(px(SUB_W))
        .p(px(PAD))
        .flex()
        .flex_col()
        .gap(px(GAP))
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );

    for &fs in &FONT_SIZE_LIST {
        let active = (summary.font_size - fs).abs() < 0.5;
        let fs_int = fs.round() as i32;
        let label = format!("{fs_int}");
        sub = sub.child(submenu_choice_row(
            format!("el-tb-fs-{fs_int}"),
            ui::snap_id!("chrome.edgeless_element_toolbar.sub.fs_{fs_int}"),
            label,
            ROW_H,
            active,
            ChoiceActiveStyle::BrandCheckAndHover,
            palette,
            EdgelessElementAction::SetFontSize(fs),
            cx,
        ));
    }

    (sub.into_any_element(), rect)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_align_grid_popover<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let border_col = chrome_border_color(palette);
    const GAP: f32 = 8.0;
    const PAD: f32 = 8.0;
    const SEPARATOR_HEIGHT: f32 = 8.0;
    const SUB_W: f32 = 4.0 * BTN_SIZE + 3.0 * GAP + 2.0 * PAD + 2.0;
    const SUB_H: f32 = 3.0 * BTN_SIZE + GAP + SEPARATOR_HEIGHT + 2.0 * PAD + 2.0;
    let rect = place_toolbar_popover(
        trigger_rect,
        (SUB_W, SUB_H),
        (viewport_width, viewport_height),
        Placement::BelowStart,
    );
    let hover_bg = palette.hover;
    let icon_col = palette.icon;
    let disabled_col = palette.text_secondary.opacity(0.4);

    let horizontal = [
        (
            "left",
            Key::EditorElementToolbarAlignLeft.t(locale),
            &icons::ALIGN_LEFT,
            AlignOp::Left,
            true,
        ),
        (
            "center_h",
            Key::EditorElementToolbarAlignHorizontally.t(locale),
            &icons::ALIGN_HORIZONTAL_CENTER,
            AlignOp::CenterH,
            true,
        ),
        (
            "right",
            Key::EditorElementToolbarAlignRight.t(locale),
            &icons::ALIGN_RIGHT,
            AlignOp::Right,
            true,
        ),
        (
            "dist_h",
            Key::EditorElementToolbarAlignDistributeHorizontally.t(locale),
            &icons::DISTRIBUTE_HORIZONTAL,
            AlignOp::DistributeH,
            summary.can_distribute,
        ),
    ];
    let vertical = [
        (
            "top",
            Key::EditorElementToolbarAlignTop.t(locale),
            &icons::ALIGN_TOP,
            AlignOp::Top,
            true,
        ),
        (
            "center_v",
            Key::EditorElementToolbarAlignVertically.t(locale),
            &icons::ALIGN_VERTICAL_CENTER,
            AlignOp::CenterV,
            true,
        ),
        (
            "bottom",
            Key::EditorElementToolbarAlignBottom.t(locale),
            &icons::ALIGN_BOTTOM,
            AlignOp::Bottom,
            true,
        ),
        (
            "dist_v",
            Key::EditorElementToolbarAlignDistributeVertically.t(locale),
            &icons::DISTRIBUTE_VERTICAL,
            AlignOp::DistributeV,
            summary.can_distribute,
        ),
    ];
    let automatic = [
        (
            "auto_arrange",
            Key::EditorElementToolbarAlignAutoArrange.t(locale),
            &icons::AUTO_TIDY_UP,
            AlignOp::AutoArrange,
            true,
        ),
        (
            "auto_resize",
            Key::EditorElementToolbarAlignResizeAndAlign.t(locale),
            &icons::RESIZE_TIDY_UP,
            AlignOp::AutoResize,
            true,
        ),
    ];

    let mut sub = floating_popover(rect, palette, theme)
        .w(px(SUB_W))
        .p(px(PAD))
        .flex()
        .flex_col()
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );

    for (row_index, row_items) in [horizontal.as_slice(), &vertical, &automatic]
        .into_iter()
        .enumerate()
    {
        if row_index == 1 {
            sub = sub.child(div().h(px(GAP)));
        }
        if row_index == 2 {
            sub = sub.child(
                div()
                    .w_full()
                    .h(px(SEPARATOR_HEIGHT))
                    .flex()
                    .items_center()
                    .child(ui_kit::hairline_h(border_col)),
            );
        }
        let mut row = div().flex().items_center().gap(px(GAP));
        for &(id, tip, glyph, op, enabled) in row_items {
            let fg = if enabled { icon_col } else { disabled_col };
            let mut cell = div()
                .id(SharedString::from(format!("el-tb-align-{id}")))
                .flex_none()
                .size(px(BTN_SIZE))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .snapshot(
                    ui::snap_id!("chrome.edgeless_element_toolbar.sub.{id}"),
                    Some(ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu")),
                )
                .snapshot_text(tip)
                .child(token_icon(glyph, ICON_SIZE, fg));
            if enabled {
                cell = cell
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(EdgelessElementAction::Align(op), window, cx);
                    }));
            }
            row = row.child(attach_tooltip(cell, tip, palette));
        }
        sub = sub.child(row);
    }

    (sub.into_any_element(), rect)
}
