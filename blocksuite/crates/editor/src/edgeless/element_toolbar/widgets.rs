//! Reusable 36 px chrome button, separator, and tooltip primitives for
//! `chrome.edgeless_element_toolbar` (aligned with BlockSuite `0.27.5` `editor-toolbar`).

use blocksuite_playground_doc::read::{StrokeStyle, TextAlign};
use ui::{
    BorderStyle, Bounds, ClickEvent, Context, Corners, Edges, FontWeight, Hsla, MouseButton,
    SharedString, TextRun, Window, canvas, div, point, prelude::*, px, size,
};

use crate::{
    i18n::{Key, Locale},
    overlays::{
        HostAction, TOOLBAR_CHROME_BTN, TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_CHROME_GAP,
        TOOLBAR_CHROME_HEIGHT, TOOLBAR_CHROME_ICON, TOOLBAR_CHROME_PX, TOOLBAR_CHROME_RADIUS,
        TOOLBAR_SEP_SLOT, chrome_border_color, text_align_icon, toolbar_tooltip_colors,
    },
    theme::{FONT_SANS, IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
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

pub(in crate::edgeless) fn attach_tooltip(
    mut el: ui::Stateful<ui::Div>,
    label: impl Into<SharedString>,
    palette: &Palette,
) -> ui::Stateful<ui::Div> {
    let tip: SharedString = label.into();
    let (bg, fg) = toolbar_tooltip_colors(palette);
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
        .child(ui_kit::hairline_v(border_col).length(px(h)))
}

pub(super) fn token_icon(
    icon: &'static ui_tokens::icons::IconDef,
    side: f32,
    color: Hsla,
) -> ui::Canvas<()> {
    let icon = IconPaint::from_def(icon);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| icon.paint(bounds, color, window, cx),
    )
    .size(px(side))
}

pub(super) fn menu_check(color: Hsla) -> ui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            IconPaint::from_def(&ui_tokens::icons::DONE).paint(bounds, color, window, cx);
        },
    )
    .w(px(16.0))
    .h(px(16.0))
}

/// Small downward chevron for dropdown triggers.
pub(super) fn chevron_down_glyph(color: Hsla) -> ui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            IconPaint::from_def(&ui_tokens::icons::ARROW_DOWN_SMALL)
                .paint(bounds, color, window, cx);
        },
    )
    .w(px(TEXT_BTN_CHEVRON))
    .h(px(TEXT_BTN_CHEVRON))
}

/// Three-dot icon for the More trigger.
pub(super) fn more_vertical_glyph(color: Hsla) -> ui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            IconPaint::from_def(&ui_tokens::icons::MORE_VERTICAL).paint(bounds, color, window, cx);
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

/// Contributed host action button on the Edgeless element toolbar, supporting optional accent
/// tinting, inline SVG icon, and text label beside the icon.
pub(super) fn host_action_btn<V: EdgelessElementToolbarHost>(
    action: &HostAction,
    width: f32,
    show_tooltips: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let hover_bg = palette.hover;
    let action_id = action.id;
    let label = action.label;
    let btn = div()
        .id(action_id)
        .flex_none()
        .w(px(width))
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
            this.edgeless_element_action(EdgelessElementAction::HostAction(action_id), window, cx);
        }))
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.{}", action_id),
            Some("chrome.edgeless_element_toolbar"),
        )
        .snapshot_text(label)
        .child(action.render_toolbar_content(ICON_SIZE, TYPOGRAPHY.font_xs_px, palette));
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
const TEXT_BTN_PAD_X: f32 = 4.0;
const TEXT_BTN_GAP: f32 = 2.0;
const TEXT_BTN_CHEVRON: f32 = 10.0;

fn text_btn_has_icon(action: &EdgelessElementAction) -> bool {
    matches!(
        action,
        EdgelessElementAction::ToggleLock
            | EdgelessElementAction::Group
            | EdgelessElementAction::WrapInFrame
            | EdgelessElementAction::InsertFrameIntoPage
            | EdgelessElementAction::InsertGroupIntoPage
            | EdgelessElementAction::ToggleNoteDisplayMode
            | EdgelessElementAction::Ungroup
    )
}

/// Width of a [`text_action_btn`] that shows `label` in full, at least `min_width`. The label is
/// shaped in the button font, as BlockSuite `editor-icon-button` sizes its `.label` to its text.
pub(super) fn fit_text_btn_width(
    window: &Window,
    label: &str,
    action: &EdgelessElementAction,
    has_chevron: bool,
    min_width: f32,
) -> f32 {
    let mut font = ui::font(FONT_SANS);
    font.weight = FontWeight::MEDIUM;
    font.fallbacks = Some(crate::default_font_fallbacks());
    let label_w = f32::from(
        window
            .text_system()
            .shape_line(
                SharedString::from(label.to_owned()),
                px(TYPOGRAPHY.font_xs_px),
                &[TextRun {
                    len: label.len(),
                    font,
                    color: ui::transparent_black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
            .width(),
    );
    let icon = if text_btn_has_icon(action) {
        ICON_SIZE + TEXT_BTN_GAP
    } else {
        0.0
    };
    let chevron = if has_chevron {
        TEXT_BTN_GAP + TEXT_BTN_CHEVRON
    } else {
        0.0
    };
    (2.0 * TEXT_BTN_PAD_X + icon + label_w + chevron)
        .ceil()
        .max(min_width)
}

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
    let has_icon = text_btn_has_icon(&action);
    let icon_color = palette.icon;
    let mut btn = div()
        .id(id)
        .flex_none()
        .w(px(width))
        .h(px(BTN_SIZE))
        .px(px(TEXT_BTN_PAD_X))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(TEXT_BTN_GAP))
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
                        use ui_tokens::icons;
                        let icon = match icon_action {
                            EdgelessElementAction::Group => &icons::GROUPING,
                            EdgelessElementAction::WrapInFrame => &icons::FRAME,
                            EdgelessElementAction::InsertFrameIntoPage
                            | EdgelessElementAction::InsertGroupIntoPage
                            | EdgelessElementAction::ToggleNoteDisplayMode => {
                                &icons::INSERT_INTO_PAGE
                            }
                            EdgelessElementAction::Ungroup => &icons::UNGROUP,
                            _ => &icons::UNLOCK,
                        };
                        IconPaint::from_def(icon).paint(bounds, icon_color, window, cx);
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
    locale: Locale,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let icon_color = palette.icon;
    let style_label = match style {
        StrokeStyle::Solid => Key::EditorElementToolbarBorderSolid,
        StrokeStyle::Dash => Key::EditorElementToolbarBorderDash,
        StrokeStyle::None => Key::EditorElementToolbarBorderNone,
    }
    .t(locale);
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
    locale: Locale,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let icon_color = if active { palette.brand } else { palette.icon };
    let label = match align {
        TextAlign::Left => Key::EditorElementToolbarTextAlignLeft,
        TextAlign::Center => Key::EditorElementToolbarTextAlignCenter,
        TextAlign::Right => Key::EditorElementToolbarTextAlignRight,
    }
    .t(locale);
    custom_icon_btn(
        "el-tb-text-align",
        ui::snap_id!("chrome.edgeless_element_toolbar.text_align"),
        label,
        BTN_SIZE,
        show_tooltips,
        palette,
        EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::TextAlign),
        text_align_icon(align, icon_color),
        cx,
    )
}

pub(super) fn text_color_btn<V: EdgelessElementToolbarHost>(
    slot: ElementColorSlot,
    active: bool,
    text_color: Hsla,
    show_tooltips: bool,
    palette: &Palette,
    locale: Locale,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let label = Key::EditorElementToolbarTextColor.t(locale);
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
        .snapshot_text(label)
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
    btn.when(show_tooltips, |btn| attach_tooltip(btn, label, palette))
}
