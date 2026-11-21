//! Complete Note style panel and scale dropdown for `chrome.edgeless_element_toolbar`
//! matching BlockSuite `blocks/note/src/configs/toolbar.ts` and `edgeless-note-style-panel.ts`:
//! - 9 Note background color swatches
//! - 6 Shadows including `Float` (`--affine-note-shadow-float`)
//! - Border style (`None` / `Solid` / `Dash`) + border width (`2..12`)
//! - Corner radius presets (`0 / 8 / 16 / 24 / 32`)
//! - Auto-height / custom-height toggle + `Scale %` dropdown (`50%..200%`).

use blocksuite_playground_doc::read::StrokeStyle;
use ui::{
    AnyElement, BorderStyle, Bounds, ClickEvent, Context, Corners, Edges, FontWeight, MouseButton,
    SharedString, canvas, div, point, prelude::*, px, size,
};

use crate::{
    block_flow::FlowRect,
    overlays::{Placement, place_popover},
    theme::{Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessElementAction, EdgelessElementToolbarHost, ElementColorSlot,
    ElementToolbarSummary, NOTE_BACKGROUND_PALETTES, NOTE_BORDER_SIZES, NOTE_CORNER_RADII,
    NOTE_SCALE_PRESETS, NOTE_SHADOW_PRESETS, color_value_matches_swatch,
    widgets::{ColorDotTokens, isolate_floating_chrome, paint_color_dot, toolbar_chrome_tokens},
};

fn section_title(label: &'static str, palette: &Palette) -> ui::Div {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_secondary)
        .child(label)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_note_style_panel<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let hover_bg = palette.hover;
    let brand = palette.brand;

    const PANEL_W: f32 = 274.0;
    const PANEL_H: f32 = 316.0;
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed = place_popover(
        trigger_rect,
        (PANEL_W, PANEL_H),
        vp_rect,
        Placement::BelowStart,
        8.0,
        10.0,
    );

    let mut panel = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .w(px(PANEL_W))
            .p(px(12.0))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .flex_col()
            .gap(px(10.0)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar.note_style_panel",
        Some(EDGELESS_VIEWPORT_ID),
    );

    // 1. Background color swatches (9 Note colors).
    panel = panel.child(section_title("Background", palette));
    let dot_tokens = ColorDotTokens::new(palette, theme);
    let mut color_row = div().flex().items_center().gap(px(4.0));
    for swatch in NOTE_BACKGROUND_PALETTES {
        let color = swatch.resolve_hsla(theme);
        let is_transparent = swatch.is_transparent();
        let selected = color_value_matches_swatch(&summary.fill_color_value, swatch, theme, false);
        let wire_val = swatch.to_color_value();
        color_row = color_row.child(
            div()
                .id(SharedString::from(format!("el-tb-note-bg-{}", swatch.key)))
                .w(px(24.0))
                .h(px(24.0))
                .rounded(px(12.0))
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
                            slot: ElementColorSlot::Fill,
                            color: wire_val.clone(),
                        },
                        window,
                        cx,
                    );
                }))
                .snapshot(
                    format_args!(
                        "chrome.edgeless_element_toolbar.note_style.bg.{}",
                        swatch.key
                    ),
                    Some("chrome.edgeless_element_toolbar.note_style_panel"),
                )
                .snapshot_text(swatch.key)
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let ox = f32::from(bounds.origin.x);
                            let oy = f32::from(bounds.origin.y);
                            let side = 16.0_f32;
                            let dx = (f32::from(bounds.size.width) - side) * 0.5;
                            let dy = (f32::from(bounds.size.height) - side) * 0.5;
                            if selected {
                                window.paint_quad(ui::quad(
                                    Bounds::new(
                                        point(px(ox + dx - 3.0), px(oy + dy - 3.0)),
                                        size(px(side + 6.0), px(side + 6.0)),
                                    ),
                                    Corners::all(px((side + 6.0) * 0.5)),
                                    ui::transparent_black(),
                                    Edges::all(px(1.5)),
                                    brand,
                                    BorderStyle::Solid,
                                ));
                            }
                            paint_color_dot(
                                bounds,
                                side,
                                color,
                                is_transparent,
                                dot_tokens,
                                window,
                            );
                        },
                    )
                    .w(px(24.0))
                    .h(px(24.0)),
                ),
        );
    }
    panel = panel.child(color_row);

    // 2. Shadow presets (6 presets including Float).
    panel = panel.child(section_title("Shadow", palette));
    let mut shadow_row = div().flex().flex_wrap().gap(px(4.0));
    for &(id, label, token) in &NOTE_SHADOW_PRESETS {
        let active = summary.note_shadow == token;
        let token_str = token.to_string();
        let fg = if active { brand } else { palette.text_primary };
        let b_col = if active { brand } else { border_col };
        shadow_row = shadow_row.child(
            div()
                .id(SharedString::from(format!("el-tb-note-shadow-{id}")))
                .px(px(8.0))
                .h(px(26.0))
                .rounded(px(4.0))
                .border(px(if active { 1.0 } else { 0.5 }))
                .border_color(b_col)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_element_action(
                        EdgelessElementAction::SetNoteShadow(token_str.clone()),
                        window,
                        cx,
                    );
                }))
                .snapshot(
                    format_args!("chrome.edgeless_element_toolbar.note_style.shadow.{id}"),
                    Some("chrome.edgeless_element_toolbar.note_style_panel"),
                )
                .snapshot_text(label)
                .child(label),
        );
    }
    panel = panel.child(shadow_row);

    // 3. Border style (None / Solid / Dash) + Border size (2..12).
    panel = panel.child(section_title("Border", palette));
    let mut border_row = div().flex().items_center().gap(px(4.0));
    for (id, label, style) in [
        ("none", "None", StrokeStyle::None),
        ("solid", "Solid", StrokeStyle::Solid),
        ("dash", "Dash", StrokeStyle::Dash),
    ] {
        let active = summary.note_border_style == style;
        let fg = if active { brand } else { palette.text_primary };
        let b_col = if active { brand } else { border_col };
        border_row = border_row.child(
            div()
                .id(SharedString::from(format!("el-tb-note-bs-{id}")))
                .px(px(8.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .border(px(if active { 1.0 } else { 0.5 }))
                .border_color(b_col)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_element_action(
                        EdgelessElementAction::SetNoteBorderStyle(style),
                        window,
                        cx,
                    );
                }))
                .snapshot(
                    format_args!("chrome.edgeless_element_toolbar.note_style.border.{id}"),
                    Some("chrome.edgeless_element_toolbar.note_style_panel"),
                )
                .snapshot_text(label)
                .child(label),
        );
    }
    panel = panel.child(border_row);

    let mut bsize_row = div().flex().items_center().gap(px(4.0));
    for &bs in &NOTE_BORDER_SIZES {
        let bs_i = bs.round() as i32;
        let active = summary.note_border_style != StrokeStyle::None
            && (summary.note_border_size - bs).abs() < 0.5;
        let fg = if active { brand } else { palette.text_primary };
        let b_col = if active { brand } else { border_col };
        bsize_row = bsize_row.child(
            div()
                .id(SharedString::from(format!("el-tb-note-bw-{bs_i}")))
                .w(px(36.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .border(px(if active { 1.0 } else { 0.5 }))
                .border_color(b_col)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_element_action(
                        EdgelessElementAction::SetNoteBorderSize(bs),
                        window,
                        cx,
                    );
                }))
                .snapshot(
                    format_args!("chrome.edgeless_element_toolbar.note_style.border_size.{bs_i}"),
                    Some("chrome.edgeless_element_toolbar.note_style_panel"),
                )
                .snapshot_text(format_args!("{bs_i}px"))
                .child(format!("{bs_i}px")),
        );
    }
    panel = panel.child(bsize_row);

    // 4. Corner radius presets (0 / 8 / 16 / 24 / 32).
    panel = panel.child(section_title("Corner radius", palette));
    let mut radius_row = div().flex().items_center().gap(px(4.0));
    for &(label, rad) in &NOTE_CORNER_RADII {
        let rad_i = rad.round() as i32;
        let active = (summary.note_border_radius - rad).abs() < 0.5;
        let fg = if active { brand } else { palette.text_primary };
        let b_col = if active { brand } else { border_col };
        radius_row = radius_row.child(
            div()
                .id(SharedString::from(format!("el-tb-note-rad-{rad_i}")))
                .flex_1()
                .h(px(24.0))
                .rounded(px(4.0))
                .border(px(if active { 1.0 } else { 0.5 }))
                .border_color(b_col)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_element_action(
                        EdgelessElementAction::SetNoteBorderRadius(rad),
                        window,
                        cx,
                    );
                }))
                .snapshot(
                    format_args!("chrome.edgeless_element_toolbar.note_style.radius.{rad_i}"),
                    Some("chrome.edgeless_element_toolbar.note_style_panel"),
                )
                .snapshot_text(label)
                .child(label),
        );
    }
    panel = panel.child(radius_row);

    // 5. Auto-height toggle.
    let auto_fg = if summary.note_auto_height {
        brand
    } else {
        palette.text_primary
    };
    let auto_b = if summary.note_auto_height {
        brand
    } else {
        border_col
    };
    let auto_label = if summary.note_auto_height {
        "Height: Auto"
    } else {
        "Height: Custom"
    };
    panel = panel.child(
        div()
            .id("el-tb-note-auto-height")
            .w_full()
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .border(px(0.5))
            .border_color(auto_b)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .font_weight(FontWeight::MEDIUM)
            .text_color(auto_fg)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.edgeless_element_action(
                    EdgelessElementAction::ToggleNoteAutoHeight,
                    window,
                    cx,
                );
            }))
            .snapshot(
                "chrome.edgeless_element_toolbar.note_style.auto_height",
                Some("chrome.edgeless_element_toolbar.note_style_panel"),
            )
            .snapshot_text(auto_label)
            .child(auto_label),
    );

    if !shadows.is_empty() {
        panel = panel.shadow(shadows.into());
    }
    (panel.into_any_element(), placed.rect)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_scale_dropdown<V: EdgelessElementToolbarHost>(
    current_scale: f32,
    is_media: bool,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    const ROW_H: f32 = 28.0;
    const GAP: f32 = 2.0;
    const PAD: f32 = 4.0;
    const SUB_W: f32 = 92.0;
    let sub_h = NOTE_SCALE_PRESETS.len() as f32 * ROW_H
        + NOTE_SCALE_PRESETS.len().saturating_sub(1) as f32 * GAP
        + 2.0 * PAD
        + 2.0;
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed = place_popover(
        trigger_rect,
        (SUB_W, sub_h),
        vp_rect,
        Placement::BelowStart,
        8.0,
        10.0,
    );
    let hover_bg = palette.hover;
    let brand = palette.brand;

    let mut sub = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .w(px(SUB_W))
            .p(px(PAD))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .flex_col()
            .gap(px(GAP)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar.sub_menu",
        Some(EDGELESS_VIEWPORT_ID),
    );

    for &sc in &NOTE_SCALE_PRESETS {
        let pct = (sc * 100.0).round() as i32;
        let active = (current_scale as f64 - sc).abs() < 0.02;
        let label = format!("{pct}%");
        let text_col = if active { brand } else { palette.text_primary };
        let action = if is_media {
            EdgelessElementAction::MediaSetScale(sc)
        } else {
            EdgelessElementAction::SetNoteScale(sc)
        };
        sub = sub.child(
            div()
                .id(SharedString::from(format!("el-tb-scale-{pct}")))
                .w_full()
                .h(px(ROW_H))
                .px(px(10.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_col)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_element_action(action.clone(), window, cx);
                }))
                .snapshot(
                    format_args!("chrome.edgeless_element_toolbar.sub.scale_{pct}"),
                    Some("chrome.edgeless_element_toolbar.sub_menu"),
                )
                .snapshot_text(&label)
                .child(div().flex_1().child(label))
                .child(if active { "\u{2713}" } else { "" }),
        );
    }

    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    (sub.into_any_element(), placed.rect)
}
