//! Complete Note style panel and scale dropdown for `chrome.edgeless_element_toolbar`
//! matching BlockSuite `blocks/note/src/configs/toolbar.ts` and `edgeless-note-style-panel.ts`:
//! - 9 Note background color swatches
//! - 6 Shadows including `Float` (`--affine-note-shadow-float`)
//! - Border style (`None` / `Solid` / `Dash`) + border width (`2..12`)
//! - Corner radius slider (0 to 32 px) and a scale dropdown (50% to 200%).

use std::{cell::Cell, rc::Rc};

use blocksuite_playground_doc::read::StrokeStyle;
use ui::{
    AnyElement, BorderStyle, Bounds, BoxShadow, ClickEvent, Context, Corners, Edges, FontWeight,
    Hsla, JustifyContent, MouseButton, SharedString, canvas, div, point, prelude::*, px, size,
};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    overlays::{Placement, place_popover},
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessElementAction, EdgelessElementToolbarHost, ElementColorSlot,
    ElementToolbarSummary, NOTE_BACKGROUND_PALETTES, NOTE_BORDER_SIZES, NOTE_CORNER_RADII,
    NOTE_SCALE_PRESETS, NOTE_SHADOW_PRESETS, color_value_matches_swatch,
    media_scale_field::build_media_scale_field,
    widgets::{
        ColorDotTokens, attach_tooltip, isolate_floating_chrome, paint_color_dot,
        stroke_style_glyph, toolbar_chrome_tokens,
    },
};

fn section_title(label: &'static str, palette: &Palette) -> ui::Div {
    div()
        .h(px(14.0))
        .line_height(px(14.0))
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_secondary)
        .child(label)
}

// The source preview SVG has a 60 × 72 view box and is displayed at half size.
const SHADOW_SAMPLE_W: f32 = 30.0;
const SHADOW_SAMPLE_H: f32 = 36.0;
const SHADOW_TILE_PADDING: f32 = 4.369;

fn shadow_sample(id: &str, fill: Hsla, palette: &Palette, theme: PlaygroundTheme) -> ui::Div {
    let dark = theme == PlaygroundTheme::Dark;
    let border = theme
        .css_color("--affine-v2-layer-insideBorder-blackBorder")
        .unwrap_or(palette.border);
    let sample = div()
        .relative()
        .w(px(SHADOW_SAMPLE_W))
        .h(px(SHADOW_SAMPLE_H));
    if id == "none" {
        let icon = IconPaint::from_def(&ui_tokens::icons::NOTE_NO_SHADOW);
        let color = palette.icon;
        return div().border_1().border_color(border).child(
            sample.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| icon.paint(bounds, color, window, cx),
                )
                .w(px(SHADOW_SAMPLE_W))
                .h(px(SHADOW_SAMPLE_H)),
            ),
        );
    }

    // CSS blur radii are twice the standard deviation used by the renderer.
    let shadow = |y, blur: f32, light_alpha, dark_alpha| {
        BoxShadow::new(
            px(0.0),
            px(y),
            ui::black().opacity(if dark { dark_alpha } else { light_alpha }),
        )
        .blur_radius(px(blur / 2.0))
    };
    let film_color = if dark {
        ui::rgb(0x7a7a7a).into()
    } else {
        ui::black()
    };
    let shadows = match id {
        "box" => vec![
            shadow(0.0, 0.874, 0.14, 0.44),
            shadow(0.109, 2.621, 0.14, 0.30),
        ],
        "sticker" => vec![
            shadow(5.68, 3.932, 0.10, 0.52),
            shadow(5.243, 5.68, 0.08, 0.22),
        ],
        "paper" => vec![shadow(0.655, 1.311, 0.14, 0.30)],
        "float" => vec![
            shadow(0.0, 0.218, 0.10, 0.44),
            shadow(2.84, 6.554, 0.09, 0.30),
        ],
        "film" => vec![BoxShadow::new(px(2.0), px(2.0), film_color)],
        _ => Vec::new(),
    };
    let ink = palette.icon.opacity(0.1);
    let sample = sample.bg(fill).children(
        [
            (6.03855, 16.15385, 2.30769, 1.0),
            (12.9231, 20.3077, 1.384615, 0.69231),
            (17.8076, 20.3077, 1.384615, 0.69231),
            (22.69215, 20.3077, 1.384615, 0.69231),
            (27.57665, 6.9231, 1.384615, 0.69231),
        ]
        .into_iter()
        .map(|(top, width, height, radius)| {
            div()
                .absolute()
                .left(px(4.615355))
                .top(px(top))
                .w(px(width))
                .h(px(height))
                .rounded(px(radius))
                .bg(ink)
        }),
    );
    let paper_color = if dark { film_color } else { ui::white() };
    div()
        .when(id == "paper", |sample| {
            sample.border(px(2.0)).border_color(paper_color)
        })
        .when(id == "film", |sample| {
            sample.border_1().border_color(film_color)
        })
        .shadow(shadows.into())
        .child(div().border_1().border_color(border).child(sample))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_note_style_panel<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    window: &mut ui::Window,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let hover_bg = palette.hover;
    let brand = palette.brand;

    const PANEL_W: f32 = 274.0;
    const PANEL_H: f32 = 267.0;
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
            .p(px(8.0))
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
    panel = panel.child(section_title(
        Key::EditorElementToolbarFillColor.t(locale),
        palette,
    ));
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
                            slot: ElementColorSlot::Fill,
                            color: wire_val.clone(),
                        },
                        window,
                        cx,
                    );
                }))
                .snapshot(
                    ui::snap_id!(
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
    panel = panel.child(section_title(
        Key::EditorElementToolbarNoteStyleShadow.t(locale),
        palette,
    ));
    let mut shadow_row = div().flex().items_center();
    shadow_row.style().justify_content = Some(JustifyContent::SpaceBetween);
    for &(id, label, token) in &NOTE_SHADOW_PRESETS {
        let label = label.t(locale);
        let active = summary.note_shadow == token;
        let button = div()
            .id(SharedString::from(format!("el-tb-note-shadow-{id}")))
            .flex_none()
            .p(px(SHADOW_TILE_PADDING))
            .rounded(px(4.0))
            .when(active, |button| button.border_1().border_color(brand))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.edgeless_element_action(
                    EdgelessElementAction::SetNoteShadow(token.to_owned()),
                    window,
                    cx,
                );
            }))
            .snapshot(
                ui::snap_id!("chrome.edgeless_element_toolbar.note_style.shadow.{id}"),
                Some("chrome.edgeless_element_toolbar.note_style_panel"),
            )
            .snapshot_text(label)
            .child(shadow_sample(id, summary.fill_color, palette, theme));
        shadow_row = shadow_row.child(attach_tooltip(button, label, palette));
    }
    panel = panel.child(shadow_row);

    panel = panel.child(section_title(
        Key::EditorElementToolbarNoteStyleBorder.t(locale),
        palette,
    ));
    let mut border_row = div().flex().items_center().gap(px(4.0));
    let icon = palette.icon;
    for (i, &width) in NOTE_BORDER_SIZES.iter().enumerate() {
        let active = summary.note_border_style != StrokeStyle::None
            && (summary.note_border_size - width).abs() < 0.5;
        let radius = 2.0 + i as f32 * 0.7;
        let id = width.round() as i32;
        border_row = border_row.child(
            div()
                .id(SharedString::from(format!("el-tb-note-bw-{id}")))
                .size(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .when(active, |s| s.bg(hover_bg))
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_element_action(
                        EdgelessElementAction::SetNoteBorderSize(width),
                        window,
                        cx,
                    );
                }))
                .snapshot(
                    ui::snap_id!("chrome.edgeless_element_toolbar.note_style.border_size.{id}"),
                    Some("chrome.edgeless_element_toolbar.note_style_panel"),
                )
                .snapshot_text(format_args!("{id}px"))
                .child(
                    div()
                        .size(px(2.0 * radius))
                        .rounded(px(radius))
                        .bg(if active { brand } else { icon }),
                ),
        );
    }
    border_row = border_row.child(div().w(px(1.0)).h(px(16.0)).bg(border_col));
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
        let active = summary.note_border_style == style;
        let button = div()
            .id(SharedString::from(format!("el-tb-note-bs-{id}")))
            .size(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .when(active, |s| s.bg(hover_bg))
            .hover(move |s| s.bg(hover_bg))
            .cursor_pointer()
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
                ui::snap_id!("chrome.edgeless_element_toolbar.note_style.border.{id}"),
                Some("chrome.edgeless_element_toolbar.note_style_panel"),
            )
            .snapshot_text(label)
            .child(stroke_style_glyph(style, if active { brand } else { icon }));
        border_row = border_row.child(attach_tooltip(button, label, palette));
    }
    panel = panel.child(border_row);

    panel = panel.child(section_title(
        Key::EditorElementToolbarNoteStyleCornerRadius.t(locale),
        palette,
    ));
    let track = Rc::new(Cell::new((0.0, 0.0)));
    let paint_track = track.clone();
    let drag = window.use_state(cx, |_, _| None::<f64>);
    let radius = drag
        .read(cx)
        .unwrap_or(summary.note_border_radius)
        .clamp(0.0, 32.0);
    let select_radius = move |x: ui::Pixels| {
        let (left, width) = track.get();
        if width <= 0.0 {
            return None;
        }
        let position = ((f32::from(x) - left) / width).clamp(0.0, 1.0);
        let index = (position * (NOTE_CORNER_RADII.len() - 1) as f32).round() as usize;
        Some(NOTE_CORNER_RADII[index].1)
    };
    let finish_drag = Rc::new(cx.listener({
        let drag = drag.clone();
        let select_radius = select_radius.clone();
        move |view, event: &ui::MouseUpEvent, window, cx| {
            let dragging = drag.update(cx, |value, cx| {
                let changed = value.take().is_some();
                if changed {
                    cx.notify();
                }
                changed
            });
            if dragging && let Some(radius) = select_radius(event.position.x) {
                cx.stop_propagation();
                view.edgeless_element_action(
                    EdgelessElementAction::SetNoteBorderRadius(radius),
                    window,
                    cx,
                );
            }
        }
    }));
    let outside_finish = finish_drag.clone();
    let slider_bg = palette.border;
    panel = panel.child(
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .id("el-tb-note-radius")
                    .flex_1()
                    .h(px(24.0))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, {
                        let drag = drag.clone();
                        let select_radius = select_radius.clone();
                        move |event, _, cx| {
                            cx.stop_propagation();
                            drag.update(cx, |value, cx| {
                                *value = select_radius(event.position.x);
                                cx.notify();
                            });
                        }
                    })
                    .on_mouse_move({
                        let select_radius = select_radius.clone();
                        move |event, _, cx| {
                            drag.update(cx, |value, cx| {
                                if value.is_some()
                                    && let Some(next) = select_radius(event.position.x)
                                    && *value != Some(next)
                                {
                                    *value = Some(next);
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .on_mouse_up(MouseButton::Left, move |event, window, cx| {
                        finish_drag(event, window, cx);
                    })
                    .on_mouse_up_out(MouseButton::Left, move |event, window, cx| {
                        outside_finish(event, window, cx);
                    })
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        if matches!(event, ClickEvent::Touch(_))
                            && let Some(radius) = select_radius(event.position().x)
                        {
                            cx.stop_propagation();
                            view.edgeless_element_action(
                                EdgelessElementAction::SetNoteBorderRadius(radius),
                                window,
                                cx,
                            );
                        }
                    }))
                    .snapshot(
                        "chrome.edgeless_element_toolbar.note_style.radius.slider",
                        Some("chrome.edgeless_element_toolbar.note_style_panel"),
                    )
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                paint_track.set((
                                    f32::from(bounds.origin.x) + 6.0,
                                    f32::from(bounds.size.width) - 12.0,
                                ));
                            },
                            move |bounds, (), window, _| {
                                let left = bounds.origin.x + px(6.0);
                                let center = bounds.origin.y + bounds.size.height * 0.5;
                                let width = (bounds.size.width - px(12.0)).max(px(0.0));
                                let steps = NOTE_CORNER_RADII.len() - 1;
                                let nearest = NOTE_CORNER_RADII
                                    .iter()
                                    .enumerate()
                                    .min_by(|(_, a), (_, b)| {
                                        (radius - a.1).abs().total_cmp(&(radius - b.1).abs())
                                    })
                                    .map_or(0, |(index, _)| index);
                                let filled = width * (nearest as f32 / steps as f32);
                                for (len, color) in [(width, slider_bg), (filled, brand)] {
                                    window.paint_quad(
                                        ui::fill(
                                            Bounds::new(
                                                point(left, center - px(2.0)),
                                                size(len, px(4.0)),
                                            ),
                                            color,
                                        )
                                        .corner_radii(px(2.0)),
                                    );
                                }
                                for index in 0..=steps {
                                    window.paint_quad(
                                        ui::fill(
                                            Bounds::new(
                                                point(
                                                    left + width * (index as f32 / steps as f32)
                                                        - px(2.0),
                                                    center - px(2.0),
                                                ),
                                                size(px(4.0), px(4.0)),
                                            ),
                                            if index <= nearest { brand } else { slider_bg },
                                        )
                                        .corner_radii(px(2.0)),
                                    );
                                }
                                window.paint_quad(
                                    ui::fill(
                                        Bounds::new(
                                            point(left + filled - px(5.0), center - px(5.0)),
                                            size(px(10.0), px(10.0)),
                                        ),
                                        brand,
                                    )
                                    .corner_radii(px(5.0)),
                                );
                            },
                        )
                        .size_full(),
                    ),
            )
            .child(
                div()
                    .w(px(30.0))
                    .text_size(px(11.0))
                    .text_color(palette.text_primary)
                    .child(format!("{}", radius.round() as u32)),
            ),
    );

    if !shadows.is_empty() {
        panel = panel.shadow(shadows.into());
    }
    (panel.into_any_element(), placed.rect)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_scale_dropdown<V: EdgelessElementToolbarHost>(
    current_scale: f32,
    media: Option<(&str, i32)>,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    window: &mut ui::Window,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let (presets, row_h, gap, pad, sub_w) = if media.is_some() {
        (&[0.5, 1.0, 2.0][..], 30.0, 4.0, 8.0, 85.0)
    } else {
        (&NOTE_SCALE_PRESETS[..], 28.0, 2.0, 4.0, 92.0)
    };
    let sub_h = presets.len() as f32 * (row_h + gap) - gap
        + 2.0 * pad
        + if media.is_some() {
            24.0 + gap + 1.0
        } else {
            2.0
        };
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed = place_popover(
        trigger_rect,
        (sub_w, sub_h),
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
            .w(px(sub_w))
            .p(px(pad))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .flex_col()
            .gap(px(gap)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar.sub_menu",
        Some(EDGELESS_VIEWPORT_ID),
    );

    for &sc in presets {
        let pct = (sc * 100.0).round() as i32;
        let active = media.map_or_else(
            || (current_scale as f64 - sc).abs() < 0.02,
            |(_, current_percent)| pct == current_percent,
        );
        let label = format!("{pct}%");
        let text_col = if media.is_some() {
            palette.icon
        } else if active {
            brand
        } else {
            palette.text_primary
        };
        let action = if media.is_some() {
            EdgelessElementAction::MediaSetScale(sc)
        } else {
            EdgelessElementAction::SetNoteScale(sc)
        };
        sub = sub.child(
            div()
                .id(SharedString::from(format!("el-tb-scale-{pct}")))
                .w_full()
                .h(px(row_h))
                .px(px(10.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_col)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when(media.is_some() && active, |row| row.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_element_action(action.clone(), window, cx);
                }))
                .snapshot(
                    ui::snap_id!("chrome.edgeless_element_toolbar.sub.scale_{pct}"),
                    Some("chrome.edgeless_element_toolbar.sub_menu"),
                )
                .snapshot_text(&label)
                .child(div().flex_1().child(label))
                .children(
                    (media.is_none() && active).then(|| super::widgets::menu_check(text_col)),
                ),
        );
    }

    if let Some((block_id, percent)) = media {
        sub = sub.child(build_media_scale_field(
            block_id, percent, palette, window, cx,
        ));
    }
    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    (sub.into_any_element(), placed.rect)
}
