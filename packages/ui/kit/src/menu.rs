//! Standard floating menu panel, row, and separator primitives.

use ui::{
    BoxShadow, CursorStyle, Div, ElementId, Hsla, InteractiveElement, Length, ParentElement,
    SharedString, Stateful, Styled, Svg, div, px, svg,
};

/// Minimum width (`180px`) of a standard floating menu panel.
pub const MENU_MIN_WIDTH: f32 = 180.0;
/// Fixed height (`30px`) of a standard menu row.
pub const MENU_ROW_HEIGHT: f32 = 30.0;
/// Vertical gap (`4px`) between sibling items in a standard menu panel.
pub const MENU_GAP: f32 = 4.0;
/// Inner padding (`8px`) of a standard menu panel.
pub const MENU_PADDING: f32 = 8.0;
/// Total slot height (`8px`) of a horizontal menu separator.
pub const MENU_SEPARATOR_HEIGHT: f32 = 8.0;
/// Square icon size (`20px`) inside a standard menu row.
pub const MENU_ICON_SIZE: f32 = 20.0;
const ROW_GROUP: &str = "menu-row";

/// Color tokens for floating menu rows across rest, hover, accent, danger, and disabled states.
#[derive(Clone, Copy)]
pub struct MenuColors {
    pub text: Hsla,
    pub text_disabled: Hsla,
    pub icon: Hsla,
    pub icon_accent: Hsla,
    pub icon_disabled: Hsla,
    pub hover_bg: Hsla,
    pub danger: Hsla,
    pub danger_bg: Hsla,
}

/// Visual and interactive role of a menu row.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuRowKind {
    Normal,
    Accent,
    Danger,
    Disabled,
}

impl MenuRowKind {
    /// Returns `self` when `enabled` is true, or [`Self::Disabled`] otherwise.
    pub fn enabled(self, enabled: bool) -> Self {
        if enabled { self } else { Self::Disabled }
    }

    /// Builds a standard `20px` row icon colored for `self`, switching to `colors.danger` on
    /// row hover when `self == Self::Danger`.
    pub fn icon(self, icon: &'static [u8], colors: impl Into<MenuColors>) -> Svg {
        let colors = colors.into();
        let color = match self {
            Self::Normal | Self::Danger => colors.icon,
            Self::Accent => colors.icon_accent,
            Self::Disabled => colors.icon_disabled,
        };
        menu_row_icon(
            icon,
            MENU_ICON_SIZE,
            color,
            ROW_GROUP,
            self == Self::Danger,
            colors,
        )
    }
}

/// Applies hover background (and danger foreground/group styling when `danger` is true) to an
/// enabled menu row.
pub fn apply_menu_row_hover(
    row: Stateful<Div>,
    group: impl Into<SharedString>,
    enabled: bool,
    danger: bool,
    colors: impl Into<MenuColors>,
) -> Stateful<Div> {
    if !enabled {
        return row;
    }
    let colors = colors.into();
    let row = if danger { row.group(group) } else { row };
    row.hover(move |s| {
        if danger {
            s.bg(colors.danger_bg).text_color(colors.danger)
        } else {
            s.bg(colors.hover_bg)
        }
    })
}

/// Renders a non-shrinking menu row icon that transitions to `colors.danger` on `group` hover
/// when `danger_hover` is true.
pub fn menu_row_icon(
    svg_bytes: &'static [u8],
    size_px: f32,
    rest_color: Hsla,
    group: impl Into<SharedString>,
    danger_hover: bool,
    colors: impl Into<MenuColors>,
) -> Svg {
    let danger_color = colors.into().danger;
    let icon = svg()
        .data(svg_bytes)
        .size(px(size_px))
        .flex_shrink(0.0)
        .text_color(rest_color);
    if danger_hover {
        icon.group_hover(group, move |s| s.text_color(danger_color))
    } else {
        icon
    }
}

/// Builds the interactive `30px` row container (`px = 4`, `gap = 8`, `radius = 4`, `14px` text)
/// with role-appropriate cursor, rest text color, and hover styling.
pub fn menu_row_box(
    id: impl Into<ElementId>,
    kind: MenuRowKind,
    colors: impl Into<MenuColors>,
) -> Stateful<Div> {
    let colors = colors.into();
    let enabled = kind != MenuRowKind::Disabled;
    let row = div()
        .id(id)
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .h(px(MENU_ROW_HEIGHT))
        .px(px(4.0))
        .gap(px(8.0))
        .rounded(px(4.0))
        .text_size(px(14.0))
        .text_color(if enabled {
            colors.text
        } else {
            colors.text_disabled
        })
        .cursor(if enabled {
            CursorStyle::PointingHand
        } else {
            CursorStyle::Arrow
        });
    apply_menu_row_hover(row, ROW_GROUP, enabled, kind == MenuRowKind::Danger, colors)
}

/// Builds a standard menu row containing an optional leading icon and a single-line truncating
/// [`menu_label`].
pub fn menu_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<&'static [u8]>,
    kind: MenuRowKind,
    colors: impl Into<MenuColors>,
) -> Stateful<Div> {
    let colors = colors.into();
    menu_row_box(id, kind, colors)
        .children(icon.map(|icon| kind.icon(icon, colors)))
        .child(menu_label(label))
}

/// Builds a single-line truncating menu row label compatible with `AvailableSpace::MaxContent`.
///
/// Uses `flex_grow(1.0) + flex_shrink(1.0) + flex_basis(Length::Auto)` rather than `.flex_1()`
/// (`flex_basis: 0%`) so intrinsic `MaxContent` measurement preserves the full label width while
/// narrow `Definite` containers still shrink and ellipsize without overflow.
pub fn menu_label(label: impl Into<SharedString>) -> Div {
    div()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(Length::Auto)
        .min_w(px(0.0))
        .truncate()
        .child(label.into())
}

/// Builds the base rounded, pointer-occluding vertical surface shared by floating menu panels.
pub fn menu_surface_base(
    id: impl Into<ElementId>,
    bg: Hsla,
    shadow: Vec<BoxShadow>,
) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .bg(bg)
        .shadow(shadow.into())
}

/// Builds a standard floating menu panel (`min_w = 180`, `p = 8`, `gap = 4`, `14px/22px` text)
/// over [`menu_surface_base`].
pub fn menu_panel(
    id: impl Into<ElementId>,
    bg: Hsla,
    text_color: Hsla,
    shadow: Vec<BoxShadow>,
) -> Stateful<Div> {
    menu_surface_base(id, bg, shadow)
        .min_w(px(MENU_MIN_WIDTH))
        .p(px(MENU_PADDING))
        .gap(px(MENU_GAP))
        .text_size(px(14.0))
        .line_height(px(22.0))
        .text_color(text_color)
}

/// Builds an `8px`-tall horizontal hairline divider between menu item groups.
pub fn menu_separator(border_color: Hsla) -> Div {
    div()
        .h(px(MENU_SEPARATOR_HEIGHT))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .child(crate::hairline_h(border_color))
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use ui::{
        AppContext as _, Application, Bounds, Context, CursorStyle, HeadlessPlatform,
        InteractiveElement, IntoElement, Modifiers, MouseMoveEvent, ParentElement, PlatformInput,
        Render, Styled, Window, WindowBounds, WindowOptions, div, point, px, rgb, size,
    };

    use super::*;

    fn test_colors() -> MenuColors {
        MenuColors {
            text: rgb(0x121212).into(),
            text_disabled: rgb(0x7a7a7a).into(),
            icon: rgb(0x77757d).into(),
            icon_accent: rgb(0x1e96eb).into(),
            icon_disabled: rgb(0xb0b0b0).into(),
            hover_bg: rgb(0xeeeeee).into(),
            danger: rgb(0xeb4335).into(),
            danger_bg: rgb(0xfdecea).into(),
        }
    }

    struct Harness;

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let colors = test_colors();
            let mut wrap = div().p(px(20.0)).flex();
            wrap.style().align_items = Some(ui::AlignItems::FlexStart);
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .id("under")
                        .absolute()
                        .inset_0()
                        .cursor(CursorStyle::PointingHand),
                )
                .child(
                    wrap.child(
                        menu_panel("panel", rgb(0xffffff).into(), colors.text, Vec::new())
                            .snapshot(ui::snap_id!("kit.menu.panel"), None)
                            .child(
                                menu_row("first", "First", None, MenuRowKind::Normal, colors)
                                    .snapshot(ui::snap_id!("kit.menu.first"), None),
                            )
                            .child(
                                menu_separator(rgb(0xe0e0e0).into())
                                    .id("sep")
                                    .snapshot(ui::snap_id!("kit.menu.sep"), None),
                            )
                            .child(
                                menu_row("second", "Second", None, MenuRowKind::Disabled, colors)
                                    .snapshot(ui::snap_id!("kit.menu.second"), None),
                            ),
                    ),
                )
        }
    }

    #[test]
    fn menu_panel_sizes_children_and_occludes_controls_behind_it() {
        let platform = HeadlessPlatform::new(320, 240, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app
            .update(|cx| {
                let fonts: Vec<Cow<'static, [u8]>> = ui_tokens::bundled_font_bytes()
                    .iter()
                    .map(|bytes| Cow::Borrowed(*bytes))
                    .collect();
                cx.text_system().add_fonts(fonts).expect("register fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(320.0), px(240.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Harness),
                )
            })
            .expect("window");
        let window = platform.windows()[0].clone();
        window.request_frame();

        let frame = app
            .update(|cx| handle.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .expect("snapshot");
        let panel = frame.elements["kit.menu.panel"].bounds;
        assert_eq!((panel.width, panel.height), (180.0, 92.0));
        for (id, top, height) in [
            ("kit.menu.first", 8.0, 30.0),
            ("kit.menu.sep", 42.0, 8.0),
            ("kit.menu.second", 54.0, 30.0),
        ] {
            let child = frame.elements[id].bounds;
            assert_eq!((child.x - panel.x, child.y - panel.y), (8.0, top), "{id}");
            assert_eq!((child.width, child.height), (164.0, height), "{id}");
        }

        let cursor_at = |x: f32, y: f32| {
            window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
            window.request_frame();
            app.update(|cx| handle.update(cx, |_, w, _| w.cursor_style()))
                .expect("cursor")
        };
        assert_eq!(cursor_at(5.0, 5.0), Some(CursorStyle::PointingHand));
        assert_ne!(
            cursor_at(panel.x + 4.0, panel.y + 4.0),
            Some(CursorStyle::PointingHand),
            "panel padding must occlude the pointer target behind it"
        );
        assert_eq!(
            cursor_at(panel.x + 40.0, panel.y + 20.0),
            Some(CursorStyle::PointingHand)
        );
        assert_eq!(
            cursor_at(panel.x + 40.0, panel.y + 68.0),
            Some(CursorStyle::Arrow)
        );
    }
}
