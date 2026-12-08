//! Reusable 36 px chrome button, separator, and tooltip primitives for
//! `chrome.edgeless_element_toolbar` (aligned with BlockSuite `0.27.5` `editor-toolbar`).

use blocksuite_playground_doc::read::{StrokeStyle, TextAlign};
use ui::{
    BorderStyle, Bounds, ClickEvent, Context, Corners, Edges, FontWeight, Hsla, MouseButton,
    SharedString, Window, canvas, div, point, prelude::*, px, size,
};

use crate::{
    overlays::{
        TOOLBAR_CHROME_BTN, TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_CHROME_GAP, TOOLBAR_CHROME_HEIGHT,
        TOOLBAR_CHROME_ICON, TOOLBAR_CHROME_PX, TOOLBAR_CHROME_RADIUS, TOOLBAR_SEP_SLOT,
        align_glyph, chrome_border_color,
    },
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{EdgelessElementAction, EdgelessElementToolbarHost, ElementColorSlot};

pub(super) const BAR_HEIGHT: f32 = TOOLBAR_CHROME_HEIGHT;
pub(super) const BAR_PAD_X: f32 = TOOLBAR_CHROME_PX;
pub(super) const BAR_GAP: f32 = TOOLBAR_CHROME_GAP;
pub(super) const BAR_RADIUS: f32 = TOOLBAR_CHROME_RADIUS;
pub(super) const BTN_SIZE: f32 = TOOLBAR_CHROME_BTN;
pub(super) const ICON_SIZE: f32 = TOOLBAR_CHROME_ICON;
pub(super) const BTN_RADIUS: f32 = TOOLBAR_CHROME_BTN_RADIUS;
pub(super) const SEP_W: f32 = TOOLBAR_SEP_SLOT;

struct ToolbarTooltipView {
    label: SharedString,
    bg: Hsla,
    fg: Hsla,
}

impl ui::Render for ToolbarTooltipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .bg(self.bg)
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(self.fg)
            .child(self.label.clone())
    }
}

pub(super) fn attach_tooltip(
    mut el: ui::Stateful<ui::Div>,
    label: impl Into<SharedString>,
    palette: &Palette,
) -> ui::Stateful<ui::Div> {
    let tip: SharedString = label.into();
    let bg = palette.text_primary;
    let fg = palette.panel;
    el.interactivity().tooltip(move |_window, cx| {
        cx.new(|_| ToolbarTooltipView {
            label: tip.clone(),
            bg,
            fg,
        })
        .into()
    });
    el
}

/// Overlay panel background and 0.5 px border tokens matching BlockSuite `panelBaseStyle`.
pub(super) fn toolbar_chrome_tokens(
    palette: &Palette,
    theme: PlaygroundTheme,
) -> (Hsla, Hsla, Vec<ui::BoxShadow>) {
    let panel_bg = theme
        .css_color("--affine-background-overlay-panel-color")
        .unwrap_or(palette.panel);
    let border_col = chrome_border_color(palette);
    let shadows = {
        let s = theme.shadows("--affine-overlay-shadow");
        if s.is_empty() {
            theme.shadows("--affine-toolbar-shadow")
        } else {
            s
        }
    };
    (panel_bg, border_col, shadows)
}

/// Theme colors shared by every palette dot of the element toolbar and its color popovers.
#[derive(Clone, Copy)]
pub(super) struct ColorDotTokens {
    panel_bg: Hsla,
    border: Hsla,
    dark_ring: Hsla,
    slash: Hsla,
    dark: bool,
}

impl ColorDotTokens {
    pub(super) fn new(palette: &Palette, theme: PlaygroundTheme) -> Self {
        let (panel_bg, border, _) = toolbar_chrome_tokens(palette, theme);
        Self {
            panel_bg,
            border,
            dark_ring: palette.text_secondary,
            slash: theme
                .css_color("--affine-error-color")
                .unwrap_or(palette.brand),
            dark: theme == PlaygroundTheme::Dark,
        }
    }
}

/// Paints a round palette dot of `diameter` centered in `bounds`. A dot that would merge into
/// the dark panel gets a 1 px ring, and a transparent color shows the panel crossed by a
/// diagonal slash.
pub(super) fn paint_color_dot(
    bounds: Bounds<ui::Pixels>,
    diameter: f32,
    color: Hsla,
    transparent: bool,
    tokens: ColorDotTokens,
    window: &mut Window,
) {
    let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
    let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
    let fill = if transparent { tokens.panel_bg } else { color };
    let dark_dot = tokens.dark && fill.l < 0.3;
    let (ring_w, ring) = if dark_dot {
        (1.0, tokens.dark_ring)
    } else {
        (0.5, tokens.border)
    };
    window.paint_quad(ui::quad(
        Bounds::new(
            point(px(cx - diameter * 0.5), px(cy - diameter * 0.5)),
            size(px(diameter), px(diameter)),
        ),
        Corners::all(px(diameter * 0.5)),
        fill,
        Edges::all(px(ring_w)),
        ring,
        BorderStyle::Solid,
    ));
    if transparent {
        let half = diameter * 5.0 / 16.0;
        let mut slash = ui::PathBuilder::stroke(px(1.25));
        slash.move_to(point(px(cx - half), px(cy + half)));
        slash.line_to(point(px(cx + half), px(cy - half)));
        if let Ok(path) = slash.build() {
            window.paint_path(path, tokens.slash);
        }
    }
}

/// Stop left/right/middle mouse presses and wheel scroll from leaking through floating chrome.
pub(super) fn isolate_floating_chrome(el: ui::Div) -> ui::Div {
    el.cursor_default()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
}

/// Full-height `0.5px` vertical separator inside a `4px` slot between action groups.
pub(super) fn toolbar_separator(border_col: Hsla) -> ui::Div {
    let h = BAR_HEIGHT - 1.0;
    div()
        .flex_none()
        .w(px(SEP_W))
        .h(px(h))
        .flex()
        .items_center()
        .justify_center()
        .child(div().w(px(0.5)).h(px(h)).bg(border_col))
}

pub(super) fn paint_group_action_icon(
    action: &EdgelessElementAction,
    bounds: Bounds<ui::Pixels>,
    color: Hsla,
    window: &mut ui::Window,
) -> bool {
    let rectangles: &[(f32, f32, f32, f32)] = match action {
        EdgelessElementAction::Group => &[(3.5, 4.0, 17.0, 16.0)],
        EdgelessElementAction::GroupSection => &[(8.0, 8.0, 6.0, 4.0), (10.0, 12.0, 6.0, 4.0)],
        _ => return false,
    };
    let scale = bounds.size.width / 24.0;
    let origin = bounds.origin;
    let at = |x, y| point(origin.x + scale * x, origin.y + scale * y);
    for &(x, y, w, h) in rectangles {
        window.paint_quad(ui::quad(
            Bounds::new(at(x, y), size(scale * w, scale * h)),
            ui::Corners::all(scale * 1.5),
            ui::transparent_black(),
            ui::Edges::all(scale * 1.5),
            color,
            ui::BorderStyle::Solid,
        ));
    }
    let mut lines = ui::PathBuilder::stroke(scale * 1.5);
    match action {
        EdgelessElementAction::Group => {
            for x in [9.0, 15.0] {
                lines.move_to(at(x, 4.0));
                lines.line_to(at(x, 20.0));
            }
        }
        EdgelessElementAction::GroupSection => {
            for (x, dx) in [(4.0, 4.0), (20.0, -4.0)] {
                for (y, dy) in [(4.0, 4.0), (20.0, -4.0)] {
                    lines.move_to(at(x + dx, y));
                    lines.line_to(at(x, y));
                    lines.line_to(at(x, y + dy));
                }
            }
        }
        _ => return true,
    }
    if let Ok(path) = lines.build() {
        window.paint_path(path, color);
    }
    true
}

/// Small downward chevron drawn inside dropdown trigger buttons (`EditorChevronDown`).
pub(super) fn chevron_down_glyph(color: Hsla) -> ui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let mut pb = ui::PathBuilder::stroke(px(1.25));
            pb.move_to(point(px(cx - 3.0), px(cy - 1.5)));
            pb.line_to(point(px(cx), px(cy + 1.8)));
            pb.line_to(point(px(cx + 3.0), px(cy - 1.5)));
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(10.0))
    .h(px(10.0))
}

/// Vertical three-dot (`⋮`) glyph for the right-side More trigger (`MoreVerticalIcon`).
pub(super) fn more_vertical_glyph(color: Hsla) -> ui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            for dy in [-5.0_f32, 0.0, 5.0] {
                window.paint_quad(
                    ui::fill(
                        Bounds::new(
                            point(px(cx - 1.3), px(cy + dy - 1.3)),
                            size(px(2.6), px(2.6)),
                        ),
                        color,
                    )
                    .corner_radii(px(1.3)),
                );
            }
        },
    )
    .w(px(ICON_SIZE))
    .h(px(ICON_SIZE))
}

/// 24×24 icon action button firing on mouse release (`on_click`) with active primary icon color
/// (no blue background) and hover tooltip.
#[allow(clippy::too_many_arguments)]
pub(super) fn icon_action_btn<V: EdgelessElementToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    label: &'static str,
    icon_name: &'static str,
    active: bool,
    show_tooltips: bool,
    palette: &Palette,
    action: EdgelessElementAction,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let icon_color = if active { palette.brand } else { palette.icon };
    let hover_bg = palette.hover;
    let btn = div()
        .id(id)
        .flex_none()
        .w(px(BTN_SIZE))
        .h(px(BTN_SIZE))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.edgeless_element_action(action.clone(), window, cx);
        }))
        .snapshot(snap_id, Some("chrome.edgeless_element_toolbar"))
        .snapshot_text(label)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    IconPaint::named(icon_name).paint(bounds, icon_color, window, cx);
                },
            )
            .w(px(ICON_SIZE))
            .h(px(ICON_SIZE)),
        );
    btn.when(show_tooltips, |btn| attach_tooltip(btn, label, palette))
}

/// 24 px high button with custom canvas glyph (e.g. `⋮ More`, stroke style, lock icon) firing
/// on release with hover tooltip.
#[allow(clippy::too_many_arguments)]
pub(super) fn custom_icon_btn<V: EdgelessElementToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    label: &'static str,
    width: f32,
    show_tooltips: bool,
    palette: &Palette,
    action: EdgelessElementAction,
    child: impl IntoElement,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let hover_bg = palette.hover;
    let btn = div()
        .id(id)
        .flex_none()
        .w(px(width))
        .h(px(BTN_SIZE))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.edgeless_element_action(action.clone(), window, cx);
        }))
        .snapshot(snap_id, Some("chrome.edgeless_element_toolbar"))
        .snapshot_text(label)
        .child(child);
    btn.when(show_tooltips, |btn| attach_tooltip(btn, label, palette))
}

/// 24×24 swatch trigger button (active = primary ring, no blue background) firing on release.
#[allow(clippy::too_many_arguments)]
pub(super) fn swatch_btn<V: EdgelessElementToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    label: &'static str,
    active: bool,
    show_tooltips: bool,
    palette: &Palette,
    slot: ElementColorSlot,
    paint: impl Fn(Bounds<ui::Pixels>, &mut Window) + 'static,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let hover_bg = palette.hover;
    let brand = palette.brand;
    let btn = div()
        .id(id)
        .flex_none()
        .w(px(BTN_SIZE))
        .h(px(BTN_SIZE))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.edgeless_element_action(
                EdgelessElementAction::ToggleColorPicker(slot),
                window,
                cx,
            );
        }))
        .snapshot(snap_id, Some("chrome.edgeless_element_toolbar"))
        .snapshot_text(label)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    paint(bounds, window);
                    if active {
                        let ring = Bounds::new(
                            point(bounds.origin.x + px(1.0), bounds.origin.y + px(1.0)),
                            size(bounds.size.width - px(2.0), bounds.size.height - px(2.0)),
                        );
                        window.paint_quad(ui::quad(
                            ring,
                            Corners::all(px(11.0)),
                            ui::transparent_black(),
                            Edges::all(px(1.5)),
                            brand,
                            BorderStyle::Solid,
                        ));
                    }
                },
            )
            .w(px(22.0))
            .h(px(22.0)),
        );
    btn.when(show_tooltips, |btn| attach_tooltip(btn, label, palette))
}

/// Compact 24 px high label/dropdown button firing on release; active state uses primary color
/// only (no blue background), with optional trailing chevron.
#[allow(clippy::too_many_arguments)]
pub(super) fn text_action_btn<V: EdgelessElementToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    label: impl Into<SharedString>,
    width: f32,
    active: bool,
    has_chevron: bool,
    show_tooltips: bool,
    palette: &Palette,
    action: EdgelessElementAction,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let label = label.into();
    let hover_bg = palette.hover;
    let text_col = if active {
        palette.brand
    } else {
        palette.text_primary
    };
    let chevron_col = if active { palette.brand } else { palette.icon };
    let tip = label.clone();
    let icon_action = action.clone();
    let has_icon = matches!(
        action,
        EdgelessElementAction::ToggleLock
            | EdgelessElementAction::Group
            | EdgelessElementAction::WrapInFrame
            | EdgelessElementAction::InsertFrameIntoPage
            | EdgelessElementAction::InsertGroupIntoPage
            | EdgelessElementAction::ToggleNoteDisplayMode
            | EdgelessElementAction::Ungroup
    );
    let icon_color = palette.icon;
    let mut btn = div()
        .id(id)
        .flex_none()
        .w(px(width))
        .h(px(BTN_SIZE))
        .px(px(4.0))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(2.0))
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
        .snapshot(snap_id, Some("chrome.edgeless_element_toolbar"))
        .snapshot_text(&label)
        .when(has_icon, |btn| {
            btn.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        if !paint_group_action_icon(&icon_action, bounds, icon_color, window) {
                            let icon = match icon_action {
                                EdgelessElementAction::WrapInFrame => &ui_tokens::icons::FRAME,
                                EdgelessElementAction::InsertFrameIntoPage
                                | EdgelessElementAction::InsertGroupIntoPage
                                | EdgelessElementAction::ToggleNoteDisplayMode => {
                                    &ui_tokens::icons::INSERT_INTO_PAGE
                                }
                                EdgelessElementAction::Ungroup => &ui_tokens::icons::UNGROUP,
                                _ => &ui_tokens::icons::UNLOCK,
                            };
                            IconPaint::from_def(icon).paint(bounds, icon_color, window, cx);
                        }
                    },
                )
                .w(px(ICON_SIZE))
                .h(px(ICON_SIZE)),
            )
        })
        .child(div().min_w(px(0.0)).truncate().child(label));
    if has_chevron {
        btn = btn.child(chevron_down_glyph(chevron_col));
    }
    btn.when(show_tooltips, |btn| attach_tooltip(btn, tip, palette))
}

pub(super) fn stroke_style_btn<V: EdgelessElementToolbarHost>(
    style: StrokeStyle,
    next_style: StrokeStyle,
    show_tooltips: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let icon_color = palette.icon;
    let style_label = match style {
        StrokeStyle::Solid => "Border: Solid",
        StrokeStyle::Dash => "Border: Dash",
        StrokeStyle::None => "Border: None",
    };
    custom_icon_btn(
        "el-tb-stroke-style",
        ui::snap_id!("chrome.edgeless_element_toolbar.stroke_style"),
        style_label,
        BTN_SIZE,
        show_tooltips,
        palette,
        EdgelessElementAction::SetStrokeStyle(next_style),
        stroke_style_glyph(style, icon_color),
        cx,
    )
}

pub(super) fn stroke_style_glyph(style: StrokeStyle, icon_color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let x0 = f32::from(bounds.origin.x) + 2.0;
            let w = (f32::from(bounds.size.width) - 4.0).max(8.0);
            match style {
                StrokeStyle::Solid => {
                    window.paint_quad(ui::fill(
                        Bounds::new(point(px(x0), px(cy - 1.0)), size(px(w), px(2.0))),
                        icon_color,
                    ));
                }
                StrokeStyle::Dash => {
                    for i in 0..3 {
                        let sx = x0 + i as f32 * 5.0;
                        window.paint_quad(ui::fill(
                            Bounds::new(point(px(sx), px(cy - 1.0)), size(px(3.5), px(2.0))),
                            icon_color,
                        ));
                    }
                }
                StrokeStyle::None => {
                    window.paint_quad(ui::quad(
                        Bounds::new(point(px(x0 + 2.0), px(cy - 5.0)), size(px(10.0), px(10.0))),
                        Corners::all(px(5.0)),
                        ui::transparent_black(),
                        Edges::all(px(1.25)),
                        icon_color.opacity(0.5),
                        BorderStyle::Dashed,
                    ));
                }
            }
        },
    )
    .w(px(18.0))
    .h(px(16.0))
}

pub(super) fn align_action_btn<V: EdgelessElementToolbarHost>(
    align: TextAlign,
    active: bool,
    show_tooltips: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let icon_color = if active { palette.brand } else { palette.icon };
    let label = match align {
        TextAlign::Left => "Text align: Left",
        TextAlign::Center => "Text align: Center",
        TextAlign::Right => "Text align: Right",
    };
    custom_icon_btn(
        "el-tb-text-align",
        ui::snap_id!("chrome.edgeless_element_toolbar.text_align"),
        label,
        BTN_SIZE,
        show_tooltips,
        palette,
        EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::TextAlign),
        align_glyph(align, icon_color),
        cx,
    )
}

pub(super) fn text_color_btn<V: EdgelessElementToolbarHost>(
    slot: ElementColorSlot,
    active: bool,
    text_color: Hsla,
    show_tooltips: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let hover_bg = palette.hover;
    let (id, snapshot_id) = if slot == ElementColorSlot::Stroke {
        ("el-tb-stroke", "chrome.edgeless_element_toolbar.stroke")
    } else {
        (
            "el-tb-text-color",
            "chrome.edgeless_element_toolbar.text_color",
        )
    };
    let btn = div()
        .id(id)
        .flex_none()
        .w(px(BTN_SIZE))
        .h(px(BTN_SIZE))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.edgeless_element_action(
                EdgelessElementAction::ToggleColorPicker(slot),
                window,
                cx,
            );
        }))
        .snapshot(snapshot_id, Some("chrome.edgeless_element_toolbar"))
        .snapshot_text("Text color")
        .when(active, |btn| btn.bg(hover_bg))
        .child(
            div()
                .size(px(16.0))
                .rounded(px(8.0))
                .border(px(1.0))
                .border_color(palette.icon.opacity(0.75))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(14.0))
                        .rounded(px(7.0))
                        .border(px(2.0))
                        .border_color(text_color),
                ),
        );
    btn.when(show_tooltips, |btn| {
        attach_tooltip(btn, "Text color", palette)
    })
}
