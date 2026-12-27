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
        TOOLBAR_SEP_SLOT, text_align_icon, toolbar_tooltip_colors,
    },
    theme::{FONT_SANS, IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

pub(super) use super::floating_panel::toolbar_chrome_tokens;
use super::{EdgelessElementAction, EdgelessElementToolbarHost, ElementColorSlot};

pub(super) const BAR_HEIGHT: f32 = TOOLBAR_CHROME_HEIGHT;
pub(super) const TOUCH_BAR_HEIGHT: f32 = 46.0;
pub(super) const BAR_PAD_X: f32 = TOOLBAR_CHROME_PX;
pub(super) const BAR_GAP: f32 = TOOLBAR_CHROME_GAP;
pub(super) const BAR_RADIUS: f32 = TOOLBAR_CHROME_RADIUS;
pub(super) const BTN_SIZE: f32 = TOOLBAR_CHROME_BTN;
pub(super) const TOUCH_BTN_SIZE: f32 = 44.0;
pub(super) const ICON_SIZE: f32 = TOOLBAR_CHROME_ICON;
pub(super) const BTN_RADIUS: f32 = TOOLBAR_CHROME_BTN_RADIUS;
pub(super) const SEP_W: f32 = TOOLBAR_SEP_SLOT;

#[derive(Clone, Copy)]
pub(super) struct ToolbarMetrics {
    pub(super) bar_height: f32,
    pub(super) btn_size: f32,
}

impl ToolbarMetrics {
    pub(super) const fn for_touch(is_touch: bool) -> Self {
        if is_touch {
            Self {
                bar_height: TOUCH_BAR_HEIGHT,
                btn_size: TOUCH_BTN_SIZE,
            }
        } else {
            Self {
                bar_height: BAR_HEIGHT,
                btn_size: BTN_SIZE,
            }
        }
    }
}

pub(in crate::edgeless) fn attach_tooltip(
    mut el: ui::Stateful<ui::Div>,
    label: impl Into<SharedString>,
    palette: &Palette,
) -> ui::Stateful<ui::Div> {
    let tip: SharedString = label.into();
    let (bg, fg) = toolbar_tooltip_colors(palette);
    el.interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            ui_kit::tooltip_bubble(tip.clone(), bg, fg).font_weight(FontWeight::MEDIUM)
        }));
    el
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

/// Full-height `0.5px` vertical separator inside a `4px` slot between action groups.
pub(super) fn toolbar_separator(border_col: Hsla, bar_height: f32) -> ui::Div {
    let h = bar_height - 1.0;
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

/// Square icon action button (`24×24` desktop, `44×44` touch) firing on release (`on_click`)
/// with active primary icon color (no blue background) and hover tooltip.
#[allow(clippy::too_many_arguments)]
pub(super) fn icon_action_btn<V: EdgelessElementToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    label: &'static str,
    icon_name: &'static str,
    btn_size: f32,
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
        .w(px(btn_size))
        .h(px(btn_size))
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
        .snapshot(
            snap_id,
            Some(ui::snap_id!("chrome.edgeless_element_toolbar")),
        )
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
    height: f32,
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
        .h(px(height))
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
            Some(ui::snap_id!("chrome.edgeless_element_toolbar")),
        )
        .snapshot_text(label)
        .child(action.render_toolbar_content(ICON_SIZE, TYPOGRAPHY.font_xs_px, palette));
    btn.when(show_tooltips, |btn| attach_tooltip(btn, label, palette))
}

/// Action button with custom canvas glyph (e.g. `⋮ More`, stroke style, lock icon) firing
/// on release with hover tooltip.
#[allow(clippy::too_many_arguments)]
pub(super) fn custom_icon_btn<V: EdgelessElementToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    label: &'static str,
    width: f32,
    height: f32,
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
        .h(px(height))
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
        .snapshot(
            snap_id,
            Some(ui::snap_id!("chrome.edgeless_element_toolbar")),
        )
        .snapshot_text(label)
        .child(child);
    btn.when(show_tooltips, |btn| attach_tooltip(btn, label, palette))
}

/// Swatch trigger button (active = primary ring, no blue background) firing on release.
#[allow(clippy::too_many_arguments)]
pub(super) fn swatch_btn<V: EdgelessElementToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    label: &'static str,
    btn_size: f32,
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
        .w(px(btn_size))
        .h(px(btn_size))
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
        .snapshot(
            snap_id,
            Some(ui::snap_id!("chrome.edgeless_element_toolbar")),
        )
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

/// How `label` sits in a [`text_action_btn`]: the label shaped in the button font, as BlockSuite
/// `editor-icon-button` sizes its `.label` to its text, and the padding, icon, and chevron around
/// it.
fn text_btn_fit(
    window: &Window,
    family: &'static str,
    label: &str,
    action: &EdgelessElementAction,
    has_chevron: bool,
) -> ui_kit::TextFit {
    let mut font = ui::font(family);
    font.weight = FontWeight::MEDIUM;
    font.fallbacks = Some(crate::default_font_fallbacks());
    let line = window.text_system().shape_line(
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
    ui_kit::TextFit {
        natural_width: f32::from(line.width()),
        leading: TEXT_BTN_PAD_X + icon,
        trailing: chevron + TEXT_BTN_PAD_X,
        ascent: f32::from(line.ascent),
        descent: f32::from(line.descent),
        ellipsis_allowed: false,
    }
}

/// Width of a [`text_action_btn`] that shows `label` in full, at least `min_width`.
pub(super) fn fit_text_btn_width(
    window: &Window,
    label: &str,
    action: &EdgelessElementAction,
    has_chevron: bool,
    min_width: f32,
) -> f32 {
    let fit = text_btn_fit(window, FONT_SANS, label, action, has_chevron);
    (fit.leading + fit.natural_width + fit.trailing)
        .ceil()
        .max(min_width)
}

/// Compact 24 px high label/dropdown button firing on release; active state uses primary color
/// only (no blue background), with optional trailing chevron, in `family` (else the inherited
/// font). Its snapshot carries `text_metrics`, so the audit and the parity checks report a
/// label that `width` cuts off.
#[allow(clippy::too_many_arguments)]
pub(super) fn text_action_btn<V: EdgelessElementToolbarHost>(
    window: &Window,
    family: Option<&'static str>,
    id: &'static str,
    snap_id: ui::SnapshotId,
    label: impl Into<SharedString>,
    width: f32,
    height: f32,
    active: bool,
    has_chevron: bool,
    show_tooltips: bool,
    palette: &Palette,
    action: EdgelessElementAction,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let label = label.into();
    let fit = ui_kit::snapshot_meta(&snap_id, || ui_kit::SnapshotMeta {
        fit: Some(text_btn_fit(
            window,
            family.unwrap_or(FONT_SANS),
            &label,
            &action,
            has_chevron,
        )),
        states: Vec::new(),
    });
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
        .h(px(height))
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
        .snapshot(
            snap_id,
            Some(ui::snap_id!("chrome.edgeless_element_toolbar")),
        )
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
        .when_some(family, |btn, family| btn.font_family(family))
        .child(div().min_w(px(0.0)).truncate().child(label))
        .children(fit);
    if has_chevron {
        btn = btn.child(chevron_down_glyph(chevron_col));
    }
    btn.when(show_tooltips, |btn| attach_tooltip(btn, tip, palette))
}

pub(super) fn stroke_style_btn<V: EdgelessElementToolbarHost>(
    style: StrokeStyle,
    next_style: StrokeStyle,
    btn_size: f32,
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
        btn_size,
        btn_size,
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
    btn_size: f32,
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
        btn_size,
        btn_size,
        show_tooltips,
        palette,
        EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::TextAlign),
        text_align_icon(align, icon_color),
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn text_color_btn<V: EdgelessElementToolbarHost>(
    slot: ElementColorSlot,
    btn_size: f32,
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
        (
            "el-tb-stroke",
            ui::snap_id!("chrome.edgeless_element_toolbar.stroke"),
        )
    } else {
        (
            "el-tb-text-color",
            ui::snap_id!("chrome.edgeless_element_toolbar.text_color"),
        )
    };
    let btn = div()
        .id(id)
        .flex_none()
        .w(px(btn_size))
        .h(px(btn_size))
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
        .snapshot(
            snapshot_id,
            Some(ui::snap_id!("chrome.edgeless_element_toolbar")),
        )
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
