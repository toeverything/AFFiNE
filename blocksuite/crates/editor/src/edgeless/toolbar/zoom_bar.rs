//! Screen-space Edgeless zoom toolbar (`chrome.edgeless_zoom`).

use ui::{AnyElement, MouseButton, Window, canvas, div, point, prelude::*, px, size};

use super::motion::{
    bind_chrome_button, chrome_motion_for_view, chrome_tooltip_element, chrome_viewport_probe,
};
use super::presets::{ChromeHoverTarget, TooltipOwner};
use super::{
    BAR_MARGIN, EDGELESS_VIEWPORT_ID, FlowRect, Palette, PlaygroundTheme, ToolbarLayout,
    ZOOM_BAR_MARGIN, ZOOM_BAR_PAD, ZOOM_BAR_RADIUS, ZOOM_BTN_HEIGHT, ZOOM_BTN_RADIUS,
};

pub(super) fn zoom_bar_width(touch_mode: bool) -> f32 {
    let (w_step, w_reset, w_fit) = if touch_mode {
        (44.0, 56.0, 44.0)
    } else {
        (28.0, 48.0, 28.0)
    };
    w_fit + w_step + w_reset + w_step + 3.0 * 4.0 + 2.0 * (ZOOM_BAR_PAD + 1.0)
}

pub(super) fn zoom_bar_height(touch_mode: bool) -> f32 {
    (if touch_mode { 44.0 } else { ZOOM_BTN_HEIGHT }) + 2.0 * (ZOOM_BAR_PAD + 1.0)
}

pub(super) fn zoom_bar_stacks_above_toolbar(
    viewport_width: f32,
    touch_mode: bool,
    toolbar_visible: bool,
) -> bool {
    if !toolbar_visible {
        return false;
    }
    let toolbar_left = ToolbarLayout::for_viewport(viewport_width).left;
    let zoom_right = ZOOM_BAR_MARGIN + zoom_bar_width(touch_mode) + 8.0;
    zoom_right > toolbar_left
}

/// Build the logical bottom-left screen-space zoom control bar (`chrome.edgeless_zoom`):
/// LTR bottom-left, RTL automatically mirrored to bottom-right, ordered `[FitIcon] [−] [100%] [+]`.
/// If the bars would overlap, place the zoom bar above the creation toolbar.
#[allow(clippy::too_many_arguments)]
pub fn build_zoom_controls<V: 'static>(
    zoom: f32,
    viewport_width: f32,
    toolbar_visible: bool,
    touch_mode: bool,
    direction: ui::Direction,
    safe_start: f32,
    safe_bottom: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    on_out: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    on_reset: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    on_in: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    on_fit: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    cx: &mut ui::Context<V>,
) -> AnyElement {
    let pct_label = format!("{}%", (zoom * 100.0).round() as i32);
    let shadows = theme.shadows("--affine-toolbar-shadow");
    let motion = chrome_motion_for_view(cx);
    let btn_h = if touch_mode { 44.0 } else { ZOOM_BTN_HEIGHT };
    let (w_step, w_reset, w_fit) = if touch_mode {
        (44.0, 56.0, 44.0)
    } else {
        (28.0, 48.0, 28.0)
    };
    let icon_color = palette.icon;

    let make_button = |idx: usize,
                       id: &'static str,
                       snap_suffix: &'static str,
                       label: ui::SharedString,
                       width: f32| {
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
            .text_size(px(if touch_mode { 14.0 } else { 12.0 }))
            .font_weight(ui::FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
            })
            .snapshot(
                format_args!("chrome.edgeless_zoom.{snap_suffix}"),
                Some("chrome.edgeless_zoom"),
            )
            .snapshot_text(&label)
            .child(label);
        bind_chrome_button(btn, target, &motion, cx, false, palette, theme)
    };

    let fit_target = ChromeHoverTarget::Zoom(0);
    let m_fit_down = motion.clone();
    let fit_btn = div()
        .id("edgeless-zoom-fit")
        .w(px(w_fit))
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
        .snapshot("chrome.edgeless_zoom.fit", Some("chrome.edgeless_zoom"))
        .snapshot_text("Fit to screen")
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| paint_fit_icon(bounds, icon_color, window),
            )
            .w(px(16.0))
            .h(px(16.0)),
        );
    let fit_btn = bind_chrome_button(fit_btn, fit_target, &motion, cx, false, palette, theme);

    let zoom_bottom = if zoom_bar_stacks_above_toolbar(viewport_width, touch_mode, toolbar_visible)
    {
        BAR_MARGIN + safe_bottom + ToolbarLayout::for_viewport(viewport_width).height + 8.0
    } else {
        ZOOM_BAR_MARGIN + safe_bottom
    };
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
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot("chrome.edgeless_zoom", Some(EDGELESS_VIEWPORT_ID))
        .child(fit_btn)
        .child(
            make_button(1, "edgeless-zoom-out", "out", "\u{2212}".into(), w_step)
                .on_click(cx.listener(on_out)),
        )
        .child(
            make_button(2, "edgeless-zoom-reset", "reset", pct_label.into(), w_reset)
                .on_click(cx.listener(on_reset)),
        )
        .child(
            make_button(3, "edgeless-zoom-in", "in", "+".into(), w_step)
                .on_click(cx.listener(on_in)),
        );

    if !shadows.is_empty() {
        bar = bar.shadow(shadows.into());
    }

    let fallback_x = match direction {
        ui::Direction::Ltr => zoom_start + ZOOM_BAR_PAD,
        ui::Direction::Rtl => (viewport_width - zoom_start - zoom_bar_width(touch_mode)).max(8.0),
    };
    let fallback_anchor = FlowRect::new(
        fallback_x,
        (720.0 - zoom_bottom - zoom_bar_height(touch_mode)).max(8.0),
        w_fit,
        btn_h,
    );
    let zoom_tooltip = chrome_tooltip_element(
        motion.clone(),
        TooltipOwner::Zoom,
        *palette,
        theme,
        viewport_width,
        fallback_anchor,
    );

    div()
        .absolute()
        .inset_0()
        .child(chrome_viewport_probe(&motion))
        .child(bar)
        .child(zoom_tooltip)
        .into_any_element()
}

fn paint_fit_icon(bounds: ui::Bounds<ui::Pixels>, color: ui::Hsla, window: &mut Window) {
    let x0 = f32::from(bounds.origin.x) + 2.5;
    let y0 = f32::from(bounds.origin.y) + 2.5;
    let x1 = f32::from(bounds.origin.x) + f32::from(bounds.size.width) - 2.5;
    let y1 = f32::from(bounds.origin.y) + f32::from(bounds.size.height) - 2.5;
    let arm = 3.5;
    let sw = 1.4;
    for (qx, qy, qw, qh) in [
        // Top-left bracket
        (x0, y0, arm, sw),
        (x0, y0, sw, arm),
        // Top-right bracket
        (x1 - arm, y0, arm, sw),
        (x1 - sw, y0, sw, arm),
        // Bottom-right bracket
        (x1 - arm, y1 - sw, arm, sw),
        (x1 - sw, y1 - arm, sw, arm),
        // Bottom-left bracket
        (x0, y1 - sw, arm, sw),
        (x0, y1 - arm, sw, arm),
    ] {
        window.paint_quad(ui::fill(
            ui::Bounds::new(point(px(qx), px(qy)), size(px(qw), px(qh))),
            color,
        ));
    }
}
