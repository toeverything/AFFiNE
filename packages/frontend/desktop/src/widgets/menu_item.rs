use ui::{
    Div, ElementId, Hsla, InteractiveElement, Length, ParentElement, SharedString, Stateful,
    Styled, Svg, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::ThemeMode;

use crate::{DesktopFlexExt as _, DesktopPalette};

/// Box-model, resting-color, and hover/disabled settings for a menu row.
#[derive(Clone, Copy)]
pub(crate) struct MenuRowStyle {
    pub height: f32,
    pub padding_x: f32,
    pub radius: f32,
    pub gap: f32,
    pub text_size: f32,
    pub icon_size: f32,
    pub rest_text: Hsla,
    pub rest_icon: Hsla,
    pub normal_hover: Hsla,
    pub disabled_opacity: f32,
}

impl MenuRowStyle {
    pub(crate) fn new(
        height: f32,
        padding_x: f32,
        radius: f32,
        gap: f32,
        text_size: f32,
        icon_size: f32,
        palette: DesktopPalette,
    ) -> Self {
        Self {
            height,
            padding_x,
            radius,
            gap,
            text_size,
            icon_size,
            rest_text: palette.text_primary,
            rest_icon: palette.text_secondary,
            normal_hover: palette.hover_color,
            disabled_opacity: 0.55,
        }
    }

    pub(crate) fn colors(mut self, rest_text: Hsla, rest_icon: Hsla) -> Self {
        self.rest_text = rest_text;
        self.rest_icon = rest_icon;
        self
    }

    pub(crate) fn normal_hover(mut self, normal_hover: Hsla) -> Self {
        self.normal_hover = normal_hover;
        self
    }

    pub(crate) fn disabled_opacity(mut self, disabled_opacity: f32) -> Self {
        self.disabled_opacity = disabled_opacity;
        self
    }
}

/// Applies group registration and danger or neutral hover styling to an enabled row.
pub(crate) fn apply_menu_row_hover(
    row: Stateful<Div>,
    group: impl Into<SharedString>,
    enabled: bool,
    danger: bool,
    palette: DesktopPalette,
) -> Stateful<Div> {
    apply_menu_row_hover_with_bg(row, group, enabled, danger, palette.hover_color, palette)
}

/// Applies group registration and danger or custom neutral hover styling to an enabled row.
pub(crate) fn apply_menu_row_hover_with_bg(
    row: Stateful<Div>,
    group: impl Into<SharedString>,
    enabled: bool,
    danger: bool,
    normal_hover: Hsla,
    palette: DesktopPalette,
) -> Stateful<Div> {
    if !enabled {
        return row;
    }
    let row = if danger { row.group(group) } else { row };
    row.hover(move |style| {
        if danger {
            style.bg(palette.danger_soft).text_color(palette.danger)
        } else {
            style.bg(normal_hover)
        }
    })
}

/// Renders a menu row SVG icon with optional group-hover danger tinting.
pub(crate) fn menu_row_icon(
    svg_bytes: &'static [u8],
    size_px: f32,
    rest_color: Hsla,
    group: impl Into<SharedString>,
    danger_hover: bool,
    palette: DesktopPalette,
) -> Svg {
    let icon = svg()
        .data(svg_bytes)
        .size(px(size_px))
        .flex_shrink(0.0)
        .text_color(rest_color);
    if danger_hover {
        icon.group_hover(group, move |style| style.text_color(palette.danger))
    } else {
        icon
    }
}

/// Builds a menu row without locking height, radius, typography, or resting colors.
#[allow(clippy::too_many_arguments)]
pub(crate) fn menu_row(
    id: impl Into<ElementId>,
    group: impl Into<SharedString>,
    label: impl Into<SharedString>,
    icon_bytes: &'static [u8],
    style: MenuRowStyle,
    enabled: bool,
    danger: bool,
    palette: DesktopPalette,
) -> Stateful<Div> {
    let group: SharedString = group.into();
    let row = div()
        .id(id)
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .h(px(style.height))
        .w_full()
        .px(px(style.padding_x))
        .gap(px(style.gap))
        .rounded(px(style.radius))
        .text_size(px(style.text_size))
        .text_color(style.rest_text);
    apply_menu_row_hover_with_bg(
        row,
        group.clone(),
        enabled,
        danger,
        style.normal_hover,
        palette,
    )
    .when(enabled, |row| row.cursor_pointer())
    .when(!enabled, |row| row.opacity(style.disabled_opacity))
    .child(menu_row_icon(
        icon_bytes,
        style.icon_size,
        style.rest_icon,
        group,
        danger && enabled,
        palette,
    ))
    .child(menu_label(label))
}

/// The label of a menu row on one line. Its flex basis is its text width, so a menu that sizes to
/// its content widens for a long label; `flex_1` would set the basis to zero and keep the menu at
/// its minimum width. A narrower menu cuts the label with an ellipsis.
pub(crate) fn menu_label(label: impl Into<SharedString>) -> Div {
    div()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(Length::Auto)
        .min_w_0()
        .truncate()
        .child(label.into())
}

/// Renders the shared floating menu container without inner padding.
pub(crate) fn menu_surface_base(
    id: impl Into<ElementId>,
    theme: ThemeMode,
    palette: DesktopPalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
}

/// Renders the shared floating menu container with border, background, and menu shadow.
pub(crate) fn menu_surface(
    id: impl Into<ElementId>,
    theme: ThemeMode,
    palette: DesktopPalette,
) -> Stateful<Div> {
    menu_surface_base(id, theme, palette).p(px(4.0))
}

/// Renders a 1px horizontal divider inside a vertical menu.
pub(crate) fn menu_divider(palette: DesktopPalette) -> Div {
    div()
        .h(px(1.0))
        .my(px(4.0))
        .flex_shrink(0.0)
        .bg(palette.border)
}
