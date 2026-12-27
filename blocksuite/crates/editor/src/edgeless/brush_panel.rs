//! Secondary color & line-width panel rendered above `chrome.edgeless_toolbar`
//! when the Brush (`P`) or Highlighter (`Shift+P`) tool is active.

use ui::{
    AnyElement, BorderStyle, Bounds, Context, Corners, Edges, Entity, MouseButton, SharedString,
    canvas, div, point, prelude::*, px, size,
};

use crate::{
    block_flow::hsla_to_css_hex,
    i18n::{Key, Locale},
    overlays::TOOLBAR_CHROME_BTN_RADIUS,
    theme::{Palette, PlaygroundTheme},
};

use super::toolbar::{
    BRUSH_TOOL_SWATCH_SPECS, ChromeHoverTarget, EdgelessChromeMotionState, bind_chrome_button,
};
use super::{
    BRUSH_LINE_WIDTHS, EDGELESS_VIEWPORT_ID, EdgelessColor, EdgelessTool, EdgelessToolbarHost,
    HIGHLIGHTER_LINE_WIDTHS,
};

/// Preset brush line widths in world pixels (`model/src/consts/line.ts`).
pub const BRUSH_WIDTH_TIERS: [f64; 6] = BRUSH_LINE_WIDTHS;
/// Preset highlighter line widths in world pixels (`model/src/consts/line.ts`).
pub const HIGHLIGHTER_WIDTH_TIERS: [f64; 6] = HIGHLIGHTER_LINE_WIDTHS;
/// Brush color token of the black swatch.
pub const DEFAULT_BRUSH_COLOR: &str = "--affine-v2-edgeless-palette-black";
/// Token of the swatch that stands for the default highlighter color.
const HIGHLIGHTER_DEFAULT_SWATCH: &str = "--affine-v2-edgeless-palette-medium-blueMedium";
/// `DefaultTheme.hightlighterColor`.
const HIGHLIGHTER_DEFAULT_COLOR: &str = "#84cfff4d";

/// The color a pen swatch writes. The black brush is `DefaultTheme.black`. A highlighter
/// color is the swatch at 30 % alpha (`adjustColorAlpha(color, 0.3)` in `pen-menu.ts`), and
/// its blue swatch is the default `#84cfff4d`.
pub fn pen_swatch_color(token: &str, highlighter: bool) -> EdgelessColor {
    let translucent = || {
        let hex = |theme: PlaygroundTheme| {
            theme
                .css_color(token)
                .map(|color| format!("{}4d", hsla_to_css_hex(color)))
        };
        match (hex(PlaygroundTheme::Dark), hex(PlaygroundTheme::Light)) {
            (Some(dark), Some(light)) if dark == light => EdgelessColor::Single(dark),
            (Some(dark), Some(light)) => EdgelessColor::Themed { dark, light },
            _ => EdgelessColor::single(token),
        }
    };
    match (highlighter, token) {
        (true, HIGHLIGHTER_DEFAULT_SWATCH) => EdgelessColor::single(HIGHLIGHTER_DEFAULT_COLOR),
        (true, _) => translucent(),
        (false, DEFAULT_BRUSH_COLOR) => EdgelessColor::themed("#ffffff", "#000000"),
        (false, "--affine-v2-edgeless-palette-white") => {
            EdgelessColor::themed("#000000", "#ffffff")
        }
        (false, _) => EdgelessColor::single(
            token
                .strip_prefix("--affine-v2-edgeless-palette-medium-")
                .and_then(|_| {
                    BRUSH_TOOL_SWATCH_SPECS
                        .iter()
                        .position(|spec| spec.1 == token)
                })
                .and_then(|index| super::element_toolbar::DEFAULT_PALETTES.get(9 + index))
                .map_or(token, |swatch| swatch.light),
        ),
    }
}

/// The token of the swatch that writes `color`, or `""` when no swatch does.
pub fn active_pen_swatch(highlighter: bool, color: &EdgelessColor) -> &'static str {
    BRUSH_TOOL_SWATCH_SPECS
        .iter()
        .map(|&(_, token, _)| token)
        .find(|token| pen_swatch_color(token, highlighter) == *color)
        .unwrap_or("")
}

/// Animated transition state for the Brush / Highlighter secondary panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BrushPanelMotion {
    pub(super) progress: f32,
    pub(super) interactive: bool,
    pub(super) highlighter_blend: f32,
}

/// Build the Brush / Highlighter secondary color & thickness panel above `chrome.edgeless_toolbar`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_brush_panel<V: EdgelessToolbarHost>(
    highlighter: bool,
    active_color: &str,
    active_width: f64,
    viewport_width: f32,
    bottom_px: f32,
    motion: BrushPanelMotion,
    chrome_motion: &Entity<EdgelessChromeMotionState>,
    palette: &Palette,
    theme: PlaygroundTheme,
    shadows: Vec<ui::BoxShadow>,
    locale: Locale,
    cx: &mut Context<V>,
) -> AnyElement {
    const SLIDE_OFFSET_PX: f32 = 12.0;
    let clamped = motion.progress.clamp(0.0, 1.0);
    let opacity = clamped.max(0.02);
    let bottom = (bottom_px - (1.0 - clamped) * SLIDE_OFFSET_PX).round();

    let widths: &[f64] = if highlighter {
        &HIGHLIGHTER_WIDTH_TIERS
    } else {
        &BRUSH_WIDTH_TIERS
    };
    const PAD: f32 = 4.0;
    const SWATCH: f32 = 24.0;
    const GAP: f32 = 2.0;
    const SEP_W: f32 = 5.0;
    let total_w = 2.0 * (SWATCH + GAP)
        + SEP_W
        + BRUSH_TOOL_SWATCH_SPECS.len() as f32 * SWATCH
        + (BRUSH_TOOL_SWATCH_SPECS.len() - 1) as f32 * GAP
        + SEP_W
        + widths.len() as f32 * SWATCH
        + (widths.len() - 1) as f32 * GAP
        + 2.0 * PAD
        + 2.0 * GAP
        + 2.0;
    let max_w = (viewport_width - 16.0).max(80.0);
    let wraps = total_w > max_w;
    let panel_w = total_w.min(max_w).ceil();
    let left = ((viewport_width - panel_w) * 0.5).max(8.0).round();
    let border_col = palette.border;
    let dark_ring = palette.text_primary.opacity(0.42);
    let brand = palette.brand;
    let icon_col = palette.icon;
    let swatch_alpha = 1.0 - 0.55 * motion.highlighter_blend.clamp(0.0, 1.0);

    let mut panel = div()
        .absolute()
        .left(px(left))
        .bottom(px(bottom))
        .p(px(PAD))
        .rounded(px(8.0))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .cursor_default()
        .flex()
        .items_center()
        .gap(px(GAP))
        .opacity(opacity);
    if wraps {
        panel = panel.w(px(panel_w)).flex_wrap();
    }
    if motion.interactive {
        panel = panel.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    let mut panel = panel.snapshot(
        ui::snap_id!("chrome.edgeless_toolbar.brush_panel"),
        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
    );

    for (id, label, tool, icon, active) in [
        (
            "pen",
            Key::EditorEdgelessToolbarToolPen,
            EdgelessTool::Brush,
            ui_tokens::icons::PEN.name,
            !highlighter,
        ),
        (
            "highlighter",
            Key::EditorEdgelessToolbarToolHighlighter,
            EdgelessTool::Highlighter,
            ui_tokens::icons::BRUSH.name,
            highlighter,
        ),
    ] {
        let mut btn = super::toolbar::creation_panel::button(
            id,
            label.t(locale),
            SWATCH,
            active,
            false,
            palette,
        )
        .snapshot(
            ui::snap_id!("chrome.edgeless_toolbar.brush_tool.{id}"),
            Some(ui::snap_id!("chrome.edgeless_toolbar.brush_panel")),
        )
        .child(super::toolbar::creation_panel::icon(
            icon,
            if active { brand } else { icon_col },
        ));
        if motion.interactive {
            let target = ChromeHoverTarget::Pen(tool == EdgelessTool::Highlighter);
            let m_down = chrome_motion.clone();
            btn = bind_chrome_button(btn, target, chrome_motion, cx, active, palette, theme)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.edgeless_select_tool(tool, window, cx);
                }));
        }
        panel = panel.child(btn);
    }
    panel = panel.child(div().w(px(1.0)).h(px(16.0)).mx(px(2.0)).bg(palette.border));

    for (idx, &w_val) in widths.iter().enumerate() {
        let selected = (active_width - w_val).abs() < 0.5;
        let dot_px = (4.0 + idx as f32 * 2.5).min(14.0);
        let width_px = w_val as i32;
        let mut btn = div()
            .id(SharedString::from(format!("brush-width-{width_px}")))
            .w(px(SWATCH))
            .h(px(SWATCH))
            .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |el| {
                el.bg(brand.opacity(if theme == PlaygroundTheme::Dark {
                    0.22
                } else {
                    0.16
                }))
            })
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.brush_width.{width_px}"),
                Some(ui::snap_id!("chrome.edgeless_toolbar.brush_panel")),
            )
            .snapshot_text(format_args!("{width_px}px"))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let cx_b = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                        let cy_b = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                        let r = dot_px * 0.5;
                        window.paint_quad(
                            ui::fill(
                                Bounds::new(
                                    point(px(cx_b - r), px(cy_b - r)),
                                    size(px(dot_px), px(dot_px)),
                                ),
                                if selected { brand } else { icon_col },
                            )
                            .corner_radii(px(r)),
                        );
                    },
                )
                .w(px(18.0))
                .h(px(18.0)),
            );
        if motion.interactive {
            let target = ChromeHoverTarget::BrushWidth(idx);
            let m_down = chrome_motion.clone();
            btn = bind_chrome_button(btn, target, chrome_motion, cx, selected, palette, theme)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
                        this.edgeless_set_brush_width(highlighter, w_val, window, cx);
                    }),
                );
        }
        panel = panel.child(btn);
    }

    panel = panel.child(div().w(px(1.0)).h(px(16.0)).mx(px(2.0)).bg(palette.border));

    for (idx, &(name, token, _label)) in BRUSH_TOOL_SWATCH_SPECS.iter().enumerate() {
        let color = theme.css_color(token).unwrap_or(palette.text_primary);
        let display_color = color.opacity(swatch_alpha);
        let selected = active_color == token;
        let token_owned = token.to_string();
        let mut btn = div()
            .id(SharedString::from(format!("brush-swatch-{name}")))
            .w(px(SWATCH))
            .h(px(SWATCH))
            .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |el| {
                el.bg(brand.opacity(if theme == PlaygroundTheme::Dark {
                    0.22
                } else {
                    0.16
                }))
            })
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.brush_color.{name}"),
                Some(ui::snap_id!("chrome.edgeless_toolbar.brush_panel")),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let inset = 4.0;
                        let side = (f32::from(bounds.size.width) - 2.0 * inset).max(10.0);
                        let ring_col = if selected {
                            brand
                        } else if theme == PlaygroundTheme::Dark && display_color.l < 0.25 {
                            dark_ring
                        } else {
                            border_col
                        };
                        window.paint_quad(ui::quad(
                            Bounds::new(
                                point(bounds.origin.x + px(inset), bounds.origin.y + px(inset)),
                                size(px(side), px(side)),
                            ),
                            Corners::all(px(side * 0.5)),
                            display_color,
                            Edges::all(px(if selected { 2.0 } else { 1.0 })),
                            ring_col,
                            BorderStyle::Solid,
                        ));
                    },
                )
                .w(px(22.0))
                .h(px(22.0)),
            );
        if motion.interactive {
            let target = ChromeHoverTarget::BrushSwatch(idx);
            let m_down = chrome_motion.clone();
            btn = bind_chrome_button(btn, target, chrome_motion, cx, selected, palette, theme)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
                        this.edgeless_set_brush_color(highlighter, token_owned.clone(), window, cx);
                    }),
                );
        }
        panel = panel.child(btn);
    }

    if !shadows.is_empty() {
        panel = panel.shadow(shadows.into());
    }
    panel.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edgeless::EdgelessProps;

    #[test]
    fn pen_swatches_map_to_default_colors() {
        let props = EdgelessProps::default();
        let (brush, _) = props.pen(false);
        let (highlighter, width) = props.pen(true);
        assert_eq!(active_pen_swatch(false, brush), DEFAULT_BRUSH_COLOR);
        assert_eq!(
            active_pen_swatch(true, highlighter),
            HIGHLIGHTER_DEFAULT_SWATCH
        );
        assert_eq!(width, 22.0);
        let green_token = "--affine-v2-edgeless-palette-medium-greenMedium";
        let green = pen_swatch_color(green_token, true);
        let EdgelessColor::Single(hex) = &green else {
            panic!("one color in both themes: {green:?}");
        };
        assert!(
            hex.starts_with('#') && hex.ends_with("4d") && hex.len() == 9,
            "{hex}"
        );
        assert_eq!(active_pen_swatch(true, &green), green_token);
        let legacy_green = pen_swatch_color("--affine-palette-line-green", true);
        assert_eq!(legacy_green, EdgelessColor::single("#7cc2704d"));
        assert_eq!(active_pen_swatch(true, &legacy_green), "");
        assert_eq!(
            active_pen_swatch(true, &EdgelessColor::single("#010203")),
            ""
        );
    }
}
