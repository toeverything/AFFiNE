//! The row layout that the properties views share: a name column and a value that wraps below it.

use ui::{Div, IntoElement, ParentElement, Styled, div, px};

use super::custom_rows;
use crate::{DesktopFlexExt, DesktopPalette};

pub(super) const CELL_PADDING: f32 = 4.0;
pub(super) const ROW_HEIGHT: f32 = 30.0;

/// Keep property names aligned in a shared column. Let oversized values wrap below it.
pub(super) fn property_row(name: Div, value: Div) -> Div {
    let mut name = name.w(px(160.0)).flex_shrink(0.0).min_w_0();
    name.style().max_size.width = Some(ui::relative(0.43).into());
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(4.0))
        .min_h(px(ROW_HEIGHT))
        .w_full()
        .text_size(px(13.0))
        .line_height(px(22.0))
        .child(name.overflow_hidden())
        .child(value.flex_1())
}

/// The value cell of a Web `PropertyRadioGroup`. The Web cell pads the track 3 px above and
/// below, and other values 4 px. This cell is `ROW_HEIGHT` tall and the caller pads it 4 px,
/// so the 24 px track centers 3 px from its edges and keeps its own 2 px inset.
pub(super) fn radio_value(track: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(ROW_HEIGHT))
        .min_w_0()
        .child(track)
}

pub(super) fn icon_secondary(palette: DesktopPalette) -> ui::Hsla {
    let tokens = crate::theme_tokens_for(
        [ui_tokens::ThemeMode::Dark, ui_tokens::ThemeMode::Light]
            [usize::from(palette.bg_canvas.l >= 0.5)],
    );
    crate::theme_color(tokens, "--affine-v2-icon-secondary", tokens.text_secondary)
}

pub(super) fn property(
    glyph: ui_tokens::icons::IconDef,
    label: &str,
    value: Div,
    palette: DesktopPalette,
) -> Div {
    property_row(
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_h(px(ROW_HEIGHT))
            .p(px(CELL_PADDING))
            .text_color(palette.text_muted)
            .child(custom_rows::icon(glyph, icon_secondary(palette)))
            .child(div().flex_1().min_w_0().truncate().child(label.to_owned())),
        value.p(px(CELL_PADDING)).text_color(palette.text_primary),
    )
}
