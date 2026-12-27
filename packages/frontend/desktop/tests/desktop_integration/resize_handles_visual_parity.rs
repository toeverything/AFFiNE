use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use affine_desktop::{DesktopAppState, DesktopShellView, register_desktop_fonts};
use anyhow::{Context as _, Result};
use image::RgbaImage;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point,
    SnapshotRect, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const SPLIT: &str = "desktop.split.resize";
const SIDEBAR: &str = "desktop.sidebar.resize";
const SPLIT_COLOR: [u8; 3] = [30, 150, 235];

#[test]
fn two_pane_divider_retains_its_line_and_glow_through_pointer_capture() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let desktop = Desktop::new(theme, false)?;
        let handle = desktop.bounds(SPLIT)?;
        assert_eq!(handle.width, 10.0);
        let y = (handle.y + 200.0) as u32;
        let center = handle.x + handle.width / 2.0;
        desktop.move_to(point(px(center - 80.0), px(y as f32)), None);
        let idle = desktop.image()?;
        assert_eq!(line_width(&idle, handle, y, SPLIT_COLOR), 0);

        // The outermost pixel of the hit area must also start a drag.
        let edge = point(px(handle.x + 0.5), px(y as f32));
        desktop.move_to(edge, None);
        let hovered = desktop.image()?;
        assert!((2..=3).contains(&line_width(&hovered, handle, y, SPLIT_COLOR)));
        let shadow_x = (handle.x + handle.width + 4.0) as u32;
        assert_ne!(hovered.get_pixel(shadow_x, y), idle.get_pixel(shadow_x, y));

        desktop.mouse_down(edge);
        let target = point(edge.x + px(40.0), edge.y);
        desktop.move_to(target, Some(MouseButton::Left));
        let moved = desktop.bounds(SPLIT)?;
        assert!((moved.x - handle.x - 40.0).abs() < 1.0);
        let dragging = desktop.image()?;
        assert!((2..=3).contains(&line_width(&dragging, moved, y, SPLIT_COLOR)));

        desktop.mouse_up(target);
        desktop.move_to(point(target.x - px(80.0), target.y), None);
        assert_eq!(desktop.bounds(SPLIT)?.x, moved.x);
        let released = desktop.image()?;
        assert_eq!(line_width(&released, moved, y, SPLIT_COLOR), 0);
        let shadow_x = (moved.x + moved.width + 4.0) as u32;
        assert_ne!(
            dragging.get_pixel(shadow_x, y),
            released.get_pixel(shadow_x, y)
        );
    }
    Ok(())
}

#[test]
fn fixed_and_floating_sidebars_show_a_centered_accent_line_on_hover_and_drag() -> Result<()> {
    for (theme, color) in [
        (ThemeMode::Light, [30, 150, 235]),
        (ThemeMode::Dark, [28, 158, 228]),
    ] {
        for floating in [false, true] {
            let desktop = Desktop::new(theme, floating)?;
            let handle = desktop.bounds(SIDEBAR)?;
            assert_eq!(handle.width, 8.0);
            assert_eq!(
                handle.y + handle.height,
                if floating { 792.0 } else { 800.0 }
            );
            let seam = handle.x as u32;
            let (x, y) = ((handle.x + 4.0) as u32, (handle.y + 200.0) as u32);
            let idle = desktop.image()?;
            desktop.move_to(point(px(x as f32), px(y as f32)), None);
            let hover = desktop.image()?;
            assert_eq!(line_width(&idle, handle, y, color), 0);
            assert_eq!(line_width(&hover, handle, y, color), 2);
            for sample_x in seam - 16..seam + 16 {
                if (seam..seam + 2).contains(&sample_x) {
                    assert!(is_color(hover.get_pixel(sample_x, y).0, color));
                } else {
                    assert_eq!(idle.get_pixel(sample_x, y), hover.get_pixel(sample_x, y));
                }
            }

            let start = point(px(x as f32), px(y as f32));
            let target = point(start.x + px(36.0), px(handle.y - 8.0));
            desktop.mouse_down(start);
            desktop.move_to(target, Some(MouseButton::Left));
            let moved = desktop.bounds(SIDEBAR)?;
            assert_eq!(moved.x, handle.x + 36.0);
            let dragging = desktop.image()?;
            assert_eq!(line_width(&dragging, moved, y, color), 4);

            desktop.mouse_up(target);
            desktop.move_to(point(target.x - px(40.0), target.y), None);
            assert_eq!(desktop.bounds(SIDEBAR)?.x, moved.x);
            let released = desktop.image()?;
            assert_eq!(line_width(&released, moved, y, color), 0);

            let moved_seam = moved.x as u32;
            for sample_x in moved_seam - 16..moved_seam + 16 {
                if (moved_seam..moved_seam + 4).contains(&sample_x) {
                    assert!(is_color(dragging.get_pixel(sample_x, y).0, color));
                } else {
                    assert_eq!(
                        dragging.get_pixel(sample_x, y),
                        released.get_pixel(sample_x, y)
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "writes offscreen evidence to RESIZE_EVIDENCE_DIR"]
fn capture_workbench_resize_handles() -> Result<()> {
    let dir =
        PathBuf::from(std::env::var_os("RESIZE_EVIDENCE_DIR").context("set RESIZE_EVIDENCE_DIR")?);
    std::fs::create_dir_all(&dir)?;
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let desktop = Desktop::new(theme, false)?;
        let split = desktop.center(SPLIT)?;
        desktop.move_to(split, None);
        desktop.save(&dir, name, "split-hover")?;
        desktop.mouse_down(split);
        desktop.move_to(point(split.x + px(40.0), split.y), Some(MouseButton::Left));
        desktop.save(&dir, name, "split-drag")?;
        desktop.mouse_up(point(split.x + px(40.0), split.y));

        for (floating, state) in [(false, "fixed"), (true, "floating")] {
            let desktop = Desktop::new(theme, floating)?;
            desktop.move_to(desktop.center(SIDEBAR)?, None);
            desktop.save(&dir, name, state)?;
        }
    }
    Ok(())
}

#[test]
#[ignore = "writes offscreen evidence to RESIZE_EVIDENCE_DIR"]
fn capture_sidebar_drag_frames() -> Result<()> {
    let dir =
        PathBuf::from(std::env::var_os("RESIZE_EVIDENCE_DIR").context("set RESIZE_EVIDENCE_DIR")?);
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        for (floating, kind) in [(false, "fixed"), (true, "floating")] {
            let dir = dir.join(format!("{name}-{kind}"));
            std::fs::create_dir_all(&dir)?;
            let desktop = Desktop::new(theme, floating)?;
            let handle = desktop.bounds(SIDEBAR)?;
            let start = point(px(handle.x + 4.0), px(handle.y + 28.0));
            desktop.move_to(start, None);
            desktop.image()?.save(dir.join("hover.png"))?;
            desktop.mouse_down(start);

            // One input and one frame per 1/60 s. Finish above the hit area.
            for step in 0..=36 {
                desktop
                    .platform
                    .advance_clock(Duration::from_secs_f64(1.0 / 60.0));
                desktop.platform.run_until_parked();
                let delta = px(step as f32);
                let target = point(start.x + delta, start.y - delta);
                desktop.move_to(target, Some(MouseButton::Left));
                desktop
                    .image()?
                    .save(dir.join(format!("drag-{step:02}.png")))?;
            }

            let target = point(start.x + px(36.0), px(handle.y - 8.0));
            desktop.mouse_up(target);
            desktop.move_to(point(target.x - px(40.0), target.y), None);
            desktop.image()?.save(dir.join("released.png"))?;
        }
    }
    Ok(())
}

fn is_color(pixel: [u8; 4], color: [u8; 3]) -> bool {
    pixel[3] == 255
        && pixel
            .into_iter()
            .zip(color)
            .all(|(actual, expected)| actual.abs_diff(expected) <= 2)
}

fn line_width(image: &RgbaImage, handle: SnapshotRect, y: u32, color: [u8; 3]) -> usize {
    let start = handle.x as u32;
    (start..start + handle.width as u32)
        .filter(|&x| is_color(image.get_pixel(x, y).0, color))
        .count()
}

struct Desktop {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Desktop {
    fn new(theme: ThemeMode, floating: bool) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        state.open_doc_in_split("doc-sync");
        state.sidebar.open = !floating;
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
        let desktop = Self {
            platform,
            app,
            handle,
            window,
        };
        desktop.frame();
        if floating {
            desktop.move_to(point(px(2.0), px(160.0)), None);
        }
        Ok(desktop)
    }

    fn frame(&self) {
        self.window.request_frame();
        self.window.request_frame();
    }

    fn bounds(&self, id: &str) -> Result<SnapshotRect> {
        self.app
            .update(|cx| {
                self.handle.update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get(id)
                        .map(|element| element.bounds)
                })
            })?
            .with_context(|| format!("find {id}"))
    }

    fn center(&self, id: &str) -> Result<Point<Pixels>> {
        let bounds = self.bounds(id)?;
        Ok(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ))
    }

    fn move_to(&self, position: Point<Pixels>, pressed_button: Option<MouseButton>) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button,
                ..Default::default()
            }));
        self.frame();
    }

    fn mouse_down(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }));
        self.frame();
    }

    fn mouse_up(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }));
        self.frame();
    }

    fn image(&self) -> Result<RgbaImage> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.render_to_image())
        })?
    }

    fn save(&self, dir: &Path, theme: &str, state: &str) -> Result<()> {
        self.image()?
            .save(dir.join(format!("{theme}-{state}.png")))?;
        Ok(())
    }
}
