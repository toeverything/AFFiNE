//! Shared surface builders for floating overlay panels and toolbar chrome menus.

use ui::{Div, SharedString, Stateful, Styled, prelude::*, px};

use crate::{block_flow::FlowRect, theme::Palette};

use super::{TOOLBAR_CHROME_BORDER, chrome_border_color, chrome_panel_bg, place};

/// Apply the shared overlay panel surface (`palette.panel` and `--affine-overlay-panel-shadow`)
/// as a column container with caller-supplied `radius` and `pad`.
///
/// Borders, opacity, occlusion, pointer listeners, and snapshot attributes stay on the caller.
pub(crate) fn overlay_panel_surface<S: Styled>(
    el: S,
    radius: f32,
    pad: f32,
    palette: &Palette,
) -> S {
    el.flex()
        .flex_col()
        .p(px(pad))
        .rounded(px(radius))
        .bg(palette.panel)
        .shadow(
            palette
                .theme
                .shadows("--affine-overlay-panel-shadow")
                .into(),
        )
}

/// Place a floating overlay panel at `rect` with `id` and the shared overlay panel surface.
pub(crate) fn placed_overlay_panel(
    id: impl Into<SharedString>,
    rect: FlowRect,
    radius: f32,
    pad: f32,
    palette: &Palette,
) -> Stateful<Div> {
    overlay_panel_surface(place(rect).id(id.into()), radius, pad, palette)
}

/// Apply the shared toolbar menu surface (`chrome_panel_bg`, `0.5px` `chrome_border_color`,
/// and `--affine-overlay-shadow`) without clipping, geometry, or motion.
pub fn chrome_menu_surface<S: Styled>(el: S, palette: &Palette) -> S {
    el.bg(chrome_panel_bg(palette))
        .border(px(TOOLBAR_CHROME_BORDER))
        .border_color(chrome_border_color(palette))
        .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
}
