//! Desktop palette adapters over [`ui_kit::menu`].

use ui::{BoxShadow, Div, ElementId, Hsla, Stateful, Styled, Svg, px, svg};
pub(crate) use ui_kit::menu::{
    MENU_GAP, MENU_ICON_SIZE, MENU_MIN_WIDTH, MENU_PADDING, MENU_ROW_HEIGHT, MENU_SEPARATOR_HEIGHT,
    MenuColors, MenuRowKind, apply_menu_row_hover, menu_label, menu_row, menu_row_box,
    menu_row_icon,
};
use ui_tokens::{ThemeMode, icons};

use crate::DesktopPalette;

impl From<DesktopPalette> for MenuColors {
    fn from(palette: DesktopPalette) -> Self {
        Self {
            text: palette.text_primary,
            text_disabled: palette.text_secondary,
            icon: palette.icon_primary,
            icon_accent: palette.accent,
            icon_disabled: palette.icon_disable,
            hover_bg: palette.hover_color,
            danger: palette.danger,
            danger_bg: palette.danger_soft,
        }
    }
}

/// The check mark at the end of a selected row.
pub(crate) fn menu_check(palette: DesktopPalette) -> Svg {
    menu_suffix_icon(icons::DONE.svg.as_bytes(), palette.accent)
}

/// The arrow at the end of a row that opens a submenu.
pub(crate) fn menu_submenu_arrow(palette: DesktopPalette) -> Svg {
    menu_suffix_icon(
        icons::ARROW_RIGHT_SMALL.svg.as_bytes(),
        palette.icon_primary,
    )
    .mirror_in_rtl(true)
}

fn menu_suffix_icon(icon: &'static [u8], color: Hsla) -> Svg {
    svg()
        .data(icon)
        .size(px(MENU_ICON_SIZE))
        .flex_shrink(0.0)
        .text_color(color)
}

fn panel_style(theme: ThemeMode) -> (Hsla, Vec<BoxShadow>) {
    let tokens = crate::theme_tokens_for(theme);
    (
        crate::theme_color(
            tokens,
            "--affine-v2-layer-background-overlayPanel",
            tokens.background_overlay_panel,
        ),
        crate::theme_shadow(theme, "--affine-menu-shadow"),
    )
}

/// The floating panel of a menu without padding, for a menu with a layout of its own.
pub(crate) fn menu_surface_base(id: impl Into<ElementId>, theme: ThemeMode) -> Stateful<Div> {
    let (bg, shadow) = panel_style(theme);
    ui_kit::menu::menu_surface_base(id, bg, shadow)
}

/// The `0.27.5` `menuContent`: the panel of a menu of [`menu_row`]s.
pub(crate) fn menu_surface(
    id: impl Into<ElementId>,
    theme: ThemeMode,
    palette: DesktopPalette,
) -> Stateful<Div> {
    let (bg, shadow) = panel_style(theme);
    ui_kit::menu::menu_panel(id, bg, palette.text_primary, shadow)
}

/// The `0.27.5` `MenuSeparator`: an 8 px tall space with a hairline in its middle.
pub(crate) fn menu_divider(palette: DesktopPalette) -> Div {
    ui_kit::menu::menu_separator(palette.border)
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext as _, Application, ApplicationHandle, Context, HeadlessPlatform, HeadlessWindow,
        InteractiveElement, IntoElement, MouseMoveEvent, ParentElement, PlatformInput, Render,
        SnapshotRect, Window, WindowHandle, WindowOptions, div, point,
    };

    use super::*;
    use crate::{DesktopFlexExt as _, palette_for, register_desktop_fonts};

    const ROWS: [(&str, MenuRowKind); 4] = [
        ("normal", MenuRowKind::Normal),
        ("accent", MenuRowKind::Accent),
        ("danger", MenuRowKind::Danger),
        ("disabled", MenuRowKind::Disabled),
    ];

    /// A menu with a row of each kind, a separator, and a last row.
    struct Menu(ThemeMode);

    impl Render for Menu {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let palette = palette_for(self.0);
            let row = |id: &'static str, kind| {
                menu_row(id, "Row", Some(icons::DELETE.svg.as_bytes()), kind, palette)
                    .snapshot(ui::snap_id!("{id}"), None)
            };
            div().flex().items_start().p(px(20.0)).child(
                menu_surface("menu", self.0, palette)
                    .snapshot(ui::snap_id!("menu"), None)
                    .children(ROWS.map(|(id, kind)| row(id, kind)))
                    .child(
                        menu_divider(palette)
                            .id("separator")
                            .snapshot(ui::snap_id!("separator"), None),
                    )
                    .child(row("last", MenuRowKind::Danger.enabled(false))),
            )
        }
    }

    struct MenuWindow {
        app: ApplicationHandle,
        handle: WindowHandle<Menu>,
        window: HeadlessWindow,
        palette: DesktopPalette,
    }

    impl MenuWindow {
        fn open(theme: ThemeMode) -> Self {
            let platform = HeadlessPlatform::new(400, 400, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Menu(theme)))
                    .expect("window")
            });
            let window = platform.windows().remove(0);
            window.request_frame();
            Self {
                app,
                handle,
                window,
                palette: palette_for(theme),
            }
        }

        fn read<T>(&self, f: impl FnOnce(&Window) -> T) -> T {
            self.app.update(|app| {
                self.handle
                    .update(app, |_, window, _| f(window))
                    .expect("menu")
            })
        }

        fn bounds(&self, id: &str) -> SnapshotRect {
            self.read(|window| window.frame_snapshot().elements[id].bounds)
        }

        /// The colors of the icon and the label of a row, and its background.
        fn paint(&self, id: &str) -> (Hsla, Hsla, Option<Hsla>) {
            let row = self.bounds(id);
            self.read(|window| {
                let scene = window.rendered_scene();
                let inside = |y: f32| y > row.y && y < row.bottom();
                let mut sprites = scene
                    .monochrome_sprites
                    .iter()
                    .filter(|sprite| inside(sprite.bounds.center().y.0))
                    .collect::<Vec<_>>();
                sprites.sort_by(|a, b| a.bounds.origin.x.0.total_cmp(&b.bounds.origin.x.0));
                let label = sprites[1].color;
                assert!(sprites[1..].iter().all(|glyph| glyph.color == label));
                let background = [self.palette.hover_color, self.palette.danger_soft]
                    .into_iter()
                    .find(|color| {
                        scene.quads.iter().any(|quad| {
                            inside(quad.bounds.center().y.0) && quad.background == (*color).into()
                        })
                    });
                (sprites[0].color, label, background)
            })
        }

        fn point_at(&self, id: &str) {
            let row = self.bounds(id);
            self.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(row.x + row.width / 2.0), px(row.center_y())),
                    ..Default::default()
                }));
            self.window.request_frame();
        }
    }

    #[test]
    fn menu_panel_rows_and_separator_take_the_0_27_5_sizes() {
        let menu = MenuWindow::open(ThemeMode::Light);
        let panel = menu.bounds("menu");
        // Five rows, one separator, and five gaps inside the padding.
        assert_eq!((panel.width, panel.height), (180.0, 194.0));
        for (id, top, height) in [
            ("normal", 8.0, 30.0),
            ("accent", 42.0, 30.0),
            ("danger", 76.0, 30.0),
            ("disabled", 110.0, 30.0),
            ("separator", 144.0, 8.0),
            ("last", 156.0, 30.0),
        ] {
            let child = menu.bounds(id);
            assert_eq!(
                (child.x - panel.x, child.y - panel.y),
                (8.0, top),
                "{id}: {child:?}"
            );
            assert_eq!((child.width, child.height), (164.0, height), "{id}");
        }
    }

    #[test]
    fn menu_rows_color_their_icon_label_and_background_by_kind_and_pointer() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = palette_for(theme);
            let menu = MenuWindow::open(theme);
            let (icon, text) = (palette.icon_primary, palette.text_primary);
            let disabled = (palette.icon_disable, palette.text_secondary, None);
            let hover = Some(palette.hover_color);
            let red = (palette.danger, palette.danger, Some(palette.danger_soft));
            for (id, rest, pointed) in [
                ("normal", (icon, text, None), (icon, text, hover)),
                (
                    "accent",
                    (palette.accent, text, None),
                    (palette.accent, text, hover),
                ),
                ("danger", (icon, text, None), red),
                ("disabled", disabled, disabled),
                // A danger row that takes no action.
                ("last", disabled, disabled),
            ] {
                assert_eq!(menu.paint(id), rest, "{theme:?} {id} at rest");
                menu.point_at(id);
                assert_eq!(menu.paint(id), pointed, "{theme:?} {id} under the pointer");
            }
        }
    }
}
