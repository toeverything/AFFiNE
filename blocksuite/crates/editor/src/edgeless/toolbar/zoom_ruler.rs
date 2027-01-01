//! Touch Edgeless zoom pill (`chrome.edgeless_zoom`), after `mobile-zoom-ruler.ts`.
//!
//! It shows the zoom percentage and a Fit button. Pinch gestures change the zoom.

use ui::{AnyElement, CursorStyle, MouseButton, Window, canvas, div, prelude::*, px};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::i18n::{Key, Locale};
use crate::theme::IconPaint;

use super::layout::{ToolbarLayout, zoom_bar_bottom, zoom_bar_start_inset};
use super::{FONT_SANS, Palette, PlaygroundTheme};

/// Width of the percentage label: a 44 px minimum text box and 12 px padding at each side.
const LABEL_WIDTH: f32 = 68.0;
/// Width of the Fit button.
const FIT_WIDTH: f32 = 36.0;
/// Height of the pill: a 32 px content box and a 1 px border at each side.
pub(super) const RULER_HEIGHT: f32 = 34.0;
/// Width of the pill: label, 1 px divider, Fit button, and a 1 px border at each side.
pub(super) const RULER_WIDTH: f32 = LABEL_WIDTH + 1.0 + FIT_WIDTH + 2.0;
/// Bottom offset of the pill inside the canvas (`mobile.css.ts`). The mobile shell keeps the
/// tab bar and the bottom safe area out of the canvas bounds.
pub(super) const RULER_BOTTOM: f32 = 10.0;
/// The Fit button takes touches in a 44 × 44 pt box around its 36 × 32 px face.
const FIT_TARGET: f32 = 44.0;

/// Build the touch zoom pill at the logical bottom start of the canvas. If the creation
/// toolbar shows and the pill would overlap it, the pill goes above the toolbar.
/// `fit_enabled` is false on a read-only canvas, as `store.readonly` disables the JS button.
#[allow(clippy::too_many_arguments)]
pub fn build_mobile_zoom_ruler<V: 'static>(
    zoom: f32,
    viewport_width: f32,
    toolbar_visible: bool,
    fit_enabled: bool,
    extra_quick: usize,
    direction: ui::Direction,
    safe_start: f32,
    safe_bottom: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    on_fit: impl Fn(&mut V, &ui::ClickEvent, &mut Window, &mut ui::Context<V>) + 'static,
    cx: &mut ui::Context<V>,
) -> AnyElement {
    let label = format!("{}%", (zoom * 100.0).round() as i32);
    let icon_color = if fit_enabled {
        palette.icon
    } else {
        theme
            .css_var("--affine-text-disable-color")
            .unwrap_or(palette.placeholder)
    };
    // The touch target overhangs the logical end edge of the pill, past the icon face.
    let mut fit = div()
        .me(px(FIT_WIDTH - FIT_TARGET), direction)
        .ps(px((FIT_WIDTH - 20.0) / 2.0), direction)
        .id("edgeless-zoom-fit")
        .flex_none()
        .w(px(FIT_TARGET))
        .h(px(FIT_TARGET))
        .flex()
        .items_center()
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
            .size(px(20.0)),
        );
    fit = if fit_enabled {
        fit.cursor_pointer().on_click(cx.listener(on_fit))
    } else {
        fit.cursor(CursorStyle::OperationNotAllowed)
    };

    let bottom = zoom_bar_bottom(
        &ToolbarLayout::for_viewport_with_extra_quick(viewport_width, extra_quick),
        viewport_width,
        true,
        toolbar_visible,
        safe_start,
        safe_bottom,
        direction,
    );
    let start = zoom_bar_start_inset(viewport_width, true, safe_start);
    let mut pill = div().absolute().bottom(px(bottom));
    pill = match direction {
        ui::Direction::Ltr => pill.left(px(start)),
        ui::Direction::Rtl => pill.right(px(start)),
    };
    pill = pill
        .h(px(RULER_HEIGHT))
        .flex()
        .items_center()
        .rounded(px(RULER_HEIGHT / 2.0))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .cursor_default()
        .font_family(FONT_SANS)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            ui::snap_id!("chrome.edgeless_zoom"),
            Some(ui::snap_id!("{}", super::EDGELESS_VIEWPORT_ID)),
        )
        .child(
            div()
                .flex_none()
                .min_w(px(LABEL_WIDTH))
                .px(px(12.0))
                .flex()
                .justify_center()
                .text_size(px(12.0))
                .line_height(px(12.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .whitespace_nowrap()
                .snapshot(
                    ui::snap_id!("chrome.edgeless_zoom.label"),
                    Some(ui::snap_id!("chrome.edgeless_zoom")),
                )
                .snapshot_text(&label)
                .child(label),
        )
        .child(div().flex_none().w(px(1.0)).h(px(16.0)).bg(palette.border))
        .child(fit);
    let shadows = theme.shadows("--affine-shadow-1");
    if !shadows.is_empty() {
        pill = pill.shadow(shadows.into());
    }
    div().absolute().inset_0().child(pill).into_any_element()
}
