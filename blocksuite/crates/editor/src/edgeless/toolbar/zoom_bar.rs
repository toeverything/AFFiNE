//! Screen-space desktop Edgeless zoom toolbar (`chrome.edgeless_zoom`). Touch form factors
//! show the pill of `zoom_ruler.rs` in its place.

use ui::{AnyElement, MouseButton, Window, canvas, div, prelude::*, px};

use crate::i18n::{Key, Locale};
use crate::theme::IconPaint;
use ui_tokens::icons;

use super::motion::{
    bind_chrome_button, chrome_motion_for_view, chrome_tooltip_element, chrome_viewport_probe,
};
use super::presets::{ChromeHoverTarget, TooltipOwner};
use super::zoom_ruler::{RULER_BOTTOM, RULER_HEIGHT, RULER_WIDTH};
use super::{
    BAR_MARGIN, EDGELESS_VIEWPORT_ID, FlowRect, Palette, PlaygroundTheme, ToolbarLayout,
    ZOOM_BAR_MARGIN, ZOOM_BAR_PAD, ZOOM_BAR_RADIUS, ZOOM_BTN_HEIGHT, ZOOM_BTN_RADIUS,
};

/// Widths of the desktop step, reset, and Fit buttons.
const W_STEP: f32 = 28.0;
const W_RESET: f32 = 48.0;
const W_FIT: f32 = 28.0;

/// Width of the zoom control: the touch pill or the desktop toolbar.
pub(super) fn zoom_bar_width(touch_mode: bool) -> f32 {
    if touch_mode {
        RULER_WIDTH
    } else {
        W_FIT + W_STEP + W_RESET + W_STEP + 3.0 * 4.0 + 2.0 * (ZOOM_BAR_PAD + 1.0)
    }
}

/// Height of the zoom control: the touch pill or the desktop toolbar.
pub(super) fn zoom_bar_height(touch_mode: bool) -> f32 {
    if touch_mode {
        RULER_HEIGHT
    } else {
        ZOOM_BTN_HEIGHT + 2.0 * (ZOOM_BAR_PAD + 1.0)
    }
}

pub(super) fn zoom_bar_stacks_above_toolbar(
    viewport_width: f32,
    touch_mode: bool,
    toolbar_visible: bool,
) -> bool {
    toolbar_visible
        && zoom_bar_overlaps_toolbar(&ToolbarLayout::for_viewport(viewport_width), touch_mode)
}

fn zoom_bar_overlaps_toolbar(layout: &ToolbarLayout, touch_mode: bool) -> bool {
    let zoom_right = ZOOM_BAR_MARGIN + zoom_bar_width(touch_mode) + 8.0;
    zoom_right > layout.left
}

pub(super) fn zoom_bar_bottom(
    layout: &ToolbarLayout,
    touch_mode: bool,
    toolbar_visible: bool,
    safe_bottom: f32,
) -> f32 {
    let margin = if toolbar_visible && zoom_bar_overlaps_toolbar(layout, touch_mode) {
        BAR_MARGIN + layout.height + 8.0
    } else if touch_mode {
        RULER_BOTTOM
    } else {
        ZOOM_BAR_MARGIN
    };
    margin + safe_bottom.max(0.0)
}

/// Build the desktop logical bottom-left screen-space zoom toolbar (`chrome.edgeless_zoom`):
/// LTR bottom-left, RTL automatically mirrored to bottom-right, ordered `[FitIcon] [−] [100%] [+]`.
/// If the bars would overlap, place the zoom bar above the creation toolbar.
#[allow(clippy::too_many_arguments)]
pub fn build_zoom_controls<V: 'static>(
    zoom: f32,
    viewport_width: f32,
    toolbar_visible: bool,
    direction: ui::Direction,
    safe_start: f32,
    safe_bottom: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    on_out: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    on_reset: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    on_in: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    on_fit: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    cx: &mut ui::Context<V>,
) -> AnyElement {
    let pct_label = format!("{}%", (zoom * 100.0).round() as i32);
    let shadows = theme.shadows("--affine-toolbar-shadow");
    let motion = chrome_motion_for_view(cx);
    let btn_h = ZOOM_BTN_HEIGHT;
    let icon_color = palette.icon;

    let make_button = |idx: usize,
                       id: &'static str,
                       snap_suffix: &'static str,
                       label: ui::SharedString,
                       width: f32,
                       icon: Option<&'static icons::IconDef>| {
        let target = ChromeHoverTarget::Zoom(idx);
        let m_down = motion.clone();
        let btn = div()
            .id(id)
            .w(px(width))
            .h(px(btn_h))
            .rounded(px(ZOOM_BTN_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .font_weight(ui::FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
            })
            .snapshot(
                ui::snap_id!("chrome.edgeless_zoom.{snap_suffix}"),
                Some(ui::snap_id!("chrome.edgeless_zoom")),
            )
            .snapshot_text(&label)
            .child(if let Some(icon) = icon {
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        IconPaint::from_def(icon).paint(bounds, icon_color, window, cx);
                    },
                )
                .size(px(24.0))
                .into_any_element()
            } else {
                label.into_any_element()
            });
        bind_chrome_button(btn, target, &motion, cx, false, palette, theme)
    };

    let fit_target = ChromeHoverTarget::Zoom(0);
    let m_fit_down = motion.clone();
    let fit_btn = div()
        .id("edgeless-zoom-fit")
        .w(px(W_FIT))
        .h(px(btn_h))
        .rounded(px(ZOOM_BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            m_fit_down.update(cx, |s, cx| s.on_mouse_down(fit_target, cx));
        })
        .on_click(cx.listener(on_fit))
        .snapshot(
            ui::snap_id!("chrome.edgeless_zoom.fit"),
            Some(ui::snap_id!("chrome.edgeless_zoom")),
        )
        .snapshot_text(Key::EditorEdgelessZoomFitToScreen.t(locale))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    IconPaint::from_def(&icons::VIEW_BAR).paint(bounds, icon_color, window, cx);
                },
            )
            .size(px(24.0)),
        );
    let fit_btn = bind_chrome_button(fit_btn, fit_target, &motion, cx, false, palette, theme);

    let zoom_bottom = zoom_bar_bottom(
        &ToolbarLayout::for_viewport(viewport_width),
        false,
        toolbar_visible,
        safe_bottom,
    );
    let zoom_start = ZOOM_BAR_MARGIN + safe_start;
    let mut bar = div().absolute().bottom(px(zoom_bottom));
    bar = match direction {
        ui::Direction::Ltr => bar.left(px(zoom_start)),
        ui::Direction::Rtl => bar.right(px(zoom_start)),
    };
    bar = bar
        .p(px(ZOOM_BAR_PAD))
        .rounded(px(ZOOM_BAR_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .cursor_default()
        .flex()
        .items_center()
        .gap(px(4.0))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            ui::snap_id!("chrome.edgeless_zoom"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        )
        .child(fit_btn)
        .child(
            make_button(
                1,
                "edgeless-zoom-out",
                "out",
                Key::EditorEdgelessZoomZoomOut.t(locale).into(),
                W_STEP,
                Some(&icons::MINUS),
            )
            .on_click(cx.listener(on_out)),
        )
        .child(
            make_button(
                2,
                "edgeless-zoom-reset",
                "reset",
                pct_label.into(),
                W_RESET,
                None,
            )
            .on_click(cx.listener(on_reset)),
        )
        .child(
            make_button(
                3,
                "edgeless-zoom-in",
                "in",
                Key::EditorEdgelessZoomZoomIn.t(locale).into(),
                W_STEP,
                Some(&icons::PLUS),
            )
            .on_click(cx.listener(on_in)),
        );

    if !shadows.is_empty() {
        bar = bar.shadow(shadows.into());
    }

    let fallback_x = match direction {
        ui::Direction::Ltr => zoom_start + ZOOM_BAR_PAD,
        ui::Direction::Rtl => (viewport_width - zoom_start - zoom_bar_width(false)).max(8.0),
    };
    let fallback_anchor = FlowRect::new(
        fallback_x,
        (720.0 - zoom_bottom - zoom_bar_height(false)).max(8.0),
        W_FIT,
        btn_h,
    );
    let zoom_tooltip = chrome_tooltip_element(
        motion.clone(),
        TooltipOwner::Zoom,
        *palette,
        theme,
        viewport_width,
        fallback_anchor,
        locale,
    );

    div()
        .absolute()
        .inset_0()
        .child(chrome_viewport_probe(&motion))
        .child(bar)
        .child(zoom_tooltip)
        .into_any_element()
}
