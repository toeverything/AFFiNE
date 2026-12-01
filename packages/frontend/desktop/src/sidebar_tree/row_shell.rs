//! The shell, icon, and label of one sidebar row.

use ui::{
    Hsla, InteractiveElement, ParentElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};

use crate::{CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, DesktopFlexExt, DesktopPalette};

pub(super) fn indent(depth: usize) -> f32 {
    6.0 + depth as f32 * 20.0
}

pub(super) fn disclosure(open: bool) -> &'static [u8] {
    if open {
        CHEVRON_DOWN_SVG
    } else {
        CHEVRON_RIGHT_SVG
    }
}

pub(super) fn icon_view(icon: &'static [u8], palette: DesktopPalette) -> ui::Svg {
    svg()
        .data(icon)
        .size(px(20.0))
        .flex_shrink(0.0)
        .text_color(palette.text_secondary)
}

pub(super) fn title_label(
    label: impl Into<ui::SharedString>,
    untitled: &'static str,
    palette: DesktopPalette,
) -> ui::Div {
    let label = label.into();
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(14.0))
        .text_color(palette.text_primary)
        .child(if label.is_empty() {
            ui::SharedString::new_static(untitled)
        } else {
            label
        })
}

/// Web paints hover and the active route with one color: `hoverOverlay` on navigation rows
/// and `--affine-hover-color` on tree nodes.
pub(super) fn row_shell(id: ui::ElementId, active: bool, highlight: Hsla) -> ui::Stateful<ui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .h(px(30.0))
        .flex_shrink(0.0)
        .px(px(6.0))
        .rounded(px(4.0))
        .overflow_hidden()
        .cursor_pointer()
        .hover(move |s| s.bg(highlight))
        .when(active, |el| el.bg(highlight))
}

pub(crate) fn nav_row(
    id: impl Into<ui::SharedString>,
    icon: &'static [u8],
    label: impl Into<ui::SharedString>,
    active: bool,
    palette: DesktopPalette,
) -> ui::Stateful<ui::Div> {
    row_shell(id.into().into(), active, palette.hover_overlay)
        .child(icon_view(icon, palette))
        .child(title_label(label, "Untitled", palette))
}
