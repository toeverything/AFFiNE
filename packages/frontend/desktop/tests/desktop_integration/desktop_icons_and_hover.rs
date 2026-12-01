use std::{fs, path::Path};

use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, palette_for, register_desktop_fonts,
    sqlite_loader::SqliteLazyBacking,
};
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow, Hsla,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput,
    Point, Rgba, SnapshotRect, Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

#[test]
fn desktop_rust_sources_use_shared_svg_assets() -> Result<()> {
    let mut directories = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                assert!(
                    !fs::read_to_string(&path)?.contains("<svg"),
                    "inline SVG in {}",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

#[test]
fn sidebar_tree_menu_hover_uses_menu_color_only_when_enabled() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        for readonly in [false, true] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            if readonly {
                state.store.sqlite_backing = Some(SqliteLazyBacking::new(
                    "readonly-preview.affine",
                    "preview",
                    0,
                ));
            }
            let shell = Shell::new(state)?;
            let color = (!readonly).then_some(palette_for(theme).hover_color);
            for (trigger, label) in [
                (
                    "desktop.sidebar.fav.doc-arch",
                    "desktop.sidebar.tree_menu.rename",
                ),
                (
                    "desktop.sidebar.folder.f-eng",
                    "desktop.sidebar.tree_menu.create_subfolder",
                ),
            ] {
                shell.right_click(trigger)?;
                shell.bounds("desktop.sidebar.tree_menu")?;
                shell.check_hover(label, 0.85, color)?;
                shell.click("desktop.sidebar.all_docs")?;
            }
        }
    }
    Ok(())
}

#[test]
fn explorer_list_and_row_menu_use_their_own_hover_colors() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let palette = palette_for(theme);
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let shell = Shell::new(state)?;
        shell.check_hover(
            "desktop.list.doc.doc-sync",
            0.5,
            Some(palette.hover_overlay),
        )?;
        shell.click("desktop.explorer.doc_menu.doc-sync")?;
        shell.bounds("desktop.explorer.menu")?;
        shell.check_hover(
            "desktop.explorer.menu.new_tab",
            0.85,
            Some(palette.hover_color),
        )?;
    }
    Ok(())
}

#[test]
fn all_docs_list_row_hover_reveals_six_dot_drag_handle_in_left_gutter() -> Result<()> {
    const ROW: &str = "desktop.list.doc.doc-sync";
    const HANDLE: &str = "desktop.explorer.drag_handle.doc-sync";

    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let shell = Shell::new(state)?;

        let row_bounds = shell.bounds(ROW)?;
        let gutter_x0 = (row_bounds.x - 16.0).max(0.0) as u32;
        let gutter_x1 = (row_bounds.x - 2.0).max(0.0) as u32;
        let gutter_y0 = row_bounds.y as u32;
        let gutter_y1 = (row_bounds.y + row_bounds.height) as u32;
        let row_sample_x = (row_bounds.x + row_bounds.width * 0.5) as u32;
        let row_sample_y = (row_bounds.y + row_bounds.height * 0.5) as u32;

        let count_gutter_ink = |bg: [u8; 4]| -> Result<usize> {
            shell.frame(|window| {
                let image = window.render_to_image()?;
                let mut ink = 0usize;
                for y in gutter_y0..gutter_y1 {
                    for x in gutter_x0..gutter_x1 {
                        if image.get_pixel(x, y).0 != bg {
                            ink += 1;
                        }
                    }
                }
                Ok(ink)
            })
        };

        shell.hover(point(px(1278.0), px(798.0)));
        let canvas_bg = shell.pixel(gutter_x0, gutter_y0)?;
        let row_bg_rest = shell.pixel(row_sample_x, row_sample_y)?;
        assert_eq!(count_gutter_ink(canvas_bg)?, 0, "{theme:?}: hidden at rest");

        // Hovering the row paints the six-dot grip in the left gutter and highlights the row.
        shell.hover(point(
            px(row_bounds.x + row_bounds.width * 0.5),
            px(row_bounds.y + row_bounds.height * 0.5),
        ));
        let handle_bounds = shell.bounds(HANDLE)?;
        assert!(
            handle_bounds.x + handle_bounds.width <= row_bounds.x,
            "{theme:?}: handle {handle_bounds:?} must sit left of row {row_bounds:?}"
        );
        let row_bg_hover = shell.pixel(row_sample_x, row_sample_y)?;
        assert_ne!(row_bg_hover, row_bg_rest, "{theme:?}: row hover fill");
        assert!(
            count_gutter_ink(canvas_bg)? > 0,
            "{theme:?}: grip must paint on row hover"
        );

        // Moving onto the drag handle itself keeps both the grip and row hover highlight active,
        // and lights up the handle's own hover overlay without painting it during row-only hover.
        let handle_bg_x = (handle_bounds.x + handle_bounds.width - 11.0) as u32;
        let handle_bg_y = (handle_bounds.y + handle_bounds.height * 0.5 - 13.0) as u32;
        assert_eq!(
            shell.pixel(handle_bg_x, handle_bg_y)?,
            canvas_bg,
            "{theme:?}: handle hover overlay stays off when only row is hovered"
        );
        shell.hover(point(
            px(handle_bounds.x + handle_bounds.width * 0.5),
            px(handle_bounds.y + handle_bounds.height * 0.5),
        ));
        assert_eq!(
            shell.pixel(row_sample_x, row_sample_y)?,
            row_bg_hover,
            "{theme:?}: row stays hovered while pointer is on handle"
        );
        assert_ne!(
            shell.pixel(handle_bg_x, handle_bg_y)?,
            canvas_bg,
            "{theme:?}: handle hover overlay paints when pointer is on handle"
        );
        assert!(
            count_gutter_ink(canvas_bg)? > 0,
            "{theme:?}: grip stays visible while pointer is on handle"
        );
    }
    Ok(())
}

#[test]
fn explorer_grid_hover_keeps_card_fill_and_highlights_the_edge() -> Result<()> {
    let card = "desktop.list.doc.doc-sync";
    for (theme, fill, border, hover_border) in [
        (ThemeMode::Light, 255, 230, 230),
        (ThemeMode::Dark, 37, 65, 122),
    ] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let shell = Shell::new(state)?;
        shell.click("desktop.explorer.grid")?;
        let primary = [30, 150, 235];
        for (selected, expected_border, expected_hover_border) in [
            (false, [border; 3], [hover_border; 3]),
            (true, primary, primary),
        ] {
            if selected {
                // Shift+Click on another card starts select mode, so the press that selects
                // `card` is a plain click, as it was from the removed Display menu row.
                shell.shift_click("desktop.list.doc.doc-arch")?;
                shell.click(card)?;
                shell.click("desktop.list.doc.doc-arch")?;
            }
            let bounds = shell.bounds(card)?;
            let x = (bounds.x + bounds.width * 0.75) as u32;
            let top = bounds.y as u32;
            let inside = (bounds.y + bounds.height * 0.62) as u32;
            let below = (bounds.y + bounds.height + 3.0) as u32;
            let grid_pixels = || {
                shell.frame(|window| {
                    let image = window.render_to_image()?;
                    Ok([inside, top, below].map(|y| image.get_pixel(x, y).0))
                })
            };

            shell.hover(point(px(1278.0), px(798.0)));
            let [background, border_before, shadow_before] = grid_pixels()?;
            check_rgb(background, [fill; 3], "grid card background");
            check_rgb(border_before, expected_border, "grid card border");
            shell.hover(point(px(x as f32 + 0.5), px(inside as f32 + 0.5)));
            let [hover_fill, border_after, shadow_after] = grid_pixels()?;
            assert_eq!(hover_fill, background, "{theme:?}: card fill");
            check_rgb(
                border_after,
                expected_hover_border,
                "hovered grid card border",
            );
            assert!(
                shadow_after[0] < shadow_before[0],
                "{theme:?}: hover shadow {shadow_before:?} became {shadow_after:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn sidebar_new_document_menu_uses_menu_hover_color() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        state.editor_settings.ask_new_doc_mode = true;
        let shell = Shell::new(state)?;
        shell.click("desktop.sidebar.new_doc_options")?;
        shell.bounds("desktop.sidebar.new_doc_menu")?;
        for id in [
            "desktop.sidebar.menu_new_page",
            "desktop.sidebar.new_edgeless",
        ] {
            shell.check_hover(id, 0.85, Some(palette_for(theme).hover_color))?;
        }
    }
    Ok(())
}

fn check_rgb(pixel: [u8; 4], expected: [u8; 3], label: &str) {
    assert_eq!(pixel[3], 255, "{label}: surface alpha");
    for (actual, expected) in pixel.into_iter().zip(expected) {
        assert!(
            actual.abs_diff(expected) <= 1,
            "{label}: channel {actual}, expected {expected}, pixel {pixel:?}"
        );
    }
}

struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn new(state: DesktopAppState) -> Result<Self> {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx)?;
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
        })?;
        let window = platform
            .windows()
            .into_iter()
            .next()
            .context("desktop window")?;
        window.request_frame();
        Ok(Self {
            app,
            handle,
            window,
        })
    }

    fn frame<T>(&self, read: impl FnOnce(&Window) -> Result<T>) -> Result<T> {
        self.app
            .update(|cx| self.handle.update(cx, |_, window, _| read(window)))?
    }

    fn bounds(&self, id: &str) -> Result<SnapshotRect> {
        self.frame(|window| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .map(|element| element.bounds)
                .with_context(|| format!("find {id}"))
        })
    }

    fn center(&self, id: &str) -> Result<Point<Pixels>> {
        let b = self.bounds(id)?;
        Ok(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)))
    }

    fn click(&self, id: &str) -> Result<()> {
        self.window.simulate_click(self.center(id)?);
        self.window.request_frame();
        Ok(())
    }

    fn right_click(&self, id: &str) -> Result<()> {
        self.press(id, MouseButton::Right, Modifiers::default())
    }

    /// `Shift+Click`, which starts select mode from a document row.
    fn shift_click(&self, id: &str) -> Result<()> {
        self.press(
            id,
            MouseButton::Left,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        )
    }

    fn press(&self, id: &str, button: MouseButton, modifiers: Modifiers) -> Result<()> {
        let position = self.center(id)?;
        self.hover(position);
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                ..Default::default()
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }));
        self.window.request_frame();
        Ok(())
    }

    fn hover(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }));
        self.window.request_frame();
    }

    fn pixel(&self, x: u32, y: u32) -> Result<[u8; 4]> {
        self.frame(|window| Ok(window.render_to_image()?.get_pixel(x, y).0))
    }

    fn check_hover(&self, id: &str, sample_x: f32, color: Option<Hsla>) -> Result<()> {
        let bounds = self.bounds(id)?;
        // Sample the interior away from text, row controls, and rounded edges.
        let x = (bounds.x + bounds.width * sample_x) as u32;
        let y = (bounds.y + bounds.height / 2.0) as u32;
        self.hover(point(px(1278.0), px(798.0)));
        let before = self.pixel(x, y)?;
        self.hover(point(px(x as f32 + 0.5), px(y as f32 + 0.5)));
        let after = self.pixel(x, y)?;
        if let Some(color) = color {
            let color = Rgba::from(color);
            let expected = [color.r, color.g, color.b].map(|channel| channel * 255.0);
            for (i, source) in expected.into_iter().enumerate() {
                let expected = (source * color.a + f32::from(before[i]) * (1.0 - color.a)).round();
                assert!(
                    (f32::from(after[i]) - expected).abs() <= 1.0,
                    "{id} channel {i}: {before:?} became {after:?}, expected {expected}"
                );
            }
            assert_eq!(after[3], before[3], "{id}: surface alpha");
            assert_ne!(after, before, "{id}: hover must change the background");
        } else {
            assert_eq!(after, before, "{id}: disabled hover background");
        }
        Ok(())
    }
}
