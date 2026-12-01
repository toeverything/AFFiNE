//! Keyboard, layout and pixel checks for Trash confirmation and desktop tooltips.

use std::time::Duration;

use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts,
    sqlite_loader::SqliteLazyBacking,
};
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, DebugElementSnapshot, HeadlessPlatform,
    HeadlessWindow, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, SnapshotRect,
    TouchPhase, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const DOC: &str = "doc-legacy-draft";
const OPEN: &str = "desktop.trash.open.doc-legacy-draft";
const ROW_DELETE: &str = "desktop.trash.delete.doc-legacy-draft";
const RESTORE: &str = "desktop.trash.footer.restore";
const DELETE: &str = "desktop.trash.footer.delete";
const CONFIRM: &str = "desktop.trash.confirm";
const CLOSE: &str = "desktop.trash.confirm.close";
const CANCEL: &str = "desktop.trash.confirm.cancel";
const CONFIRM_DELETE: &str = "desktop.trash.confirm.delete";
const BODY: &str = "desktop.trash.confirm.body";
const DESCRIPTION: &str = "desktop.trash.confirm.description";
const THEMES: [(ThemeMode, &str, u8); 2] = [
    (ThemeMode::Light, "light", 0),
    (ThemeMode::Dark, "dark", 65),
];

#[test]
fn trash_confirmation_traps_focus_and_dispatches_each_key_once() -> Result<()> {
    for (key, cancel_key) in [("enter", "space"), ("space", "enter")] {
        let desktop = Desktop::trash(ThemeMode::Light, 700, 400)?;
        desktop.open_preview(false)?;
        desktop.key("shift-tab", false)?;
        assert!(desktop.element(DELETE)?.focused);
        desktop.key(key, true)?;
        assert!(desktop.find(CONFIRM)?.is_none());

        desktop.key(key, false)?;
        assert!(desktop.element(CONFIRM_DELETE)?.focused);
        assert!(desktop.has_doc()?);
        for ignored in [key, "ctrl-a", "ctrl-enter", "shift-space"] {
            desktop.key(ignored, ignored == key)?;
            assert!(desktop.element(CONFIRM_DELETE)?.focused);
            assert!(desktop.has_doc()?);
        }
        for (tab, next) in [
            ("tab", CLOSE),
            ("tab", CANCEL),
            ("tab", CONFIRM_DELETE),
            ("shift-tab", CANCEL),
            ("shift-tab", CLOSE),
            ("shift-tab", CONFIRM_DELETE),
        ] {
            desktop.key(tab, false)?;
            for id in [CLOSE, CANCEL, CONFIRM_DELETE] {
                assert_eq!(desktop.element(id)?.focused, id == next, "{tab} {id}");
            }
        }

        desktop.key("shift-tab", false)?;
        desktop.key(cancel_key, false)?;
        assert!(desktop.find(CONFIRM)?.is_none());
        assert!(desktop.element(DELETE)?.focused);
        assert!(desktop.has_doc()?);
        desktop.key(key, false)?;
        desktop.key("escape", false)?;
        assert!(desktop.element(DELETE)?.focused);
        assert!(desktop.has_doc()?);

        desktop.key(key, false)?;
        desktop.key(cancel_key, false)?;
        assert!(desktop.find(CONFIRM)?.is_none());
        assert!(!desktop.has_doc()?);
    }
    Ok(())
}

#[test]
fn trash_confirmation_restores_row_focus_and_blocks_delete_in_readonly_workspace() -> Result<()> {
    let desktop = Desktop::trash(ThemeMode::Dark, 700, 400)?;
    desktop.click(ROW_DELETE)?;
    assert!(desktop.element(CONFIRM_DELETE)?.focused);
    desktop.key("escape", false)?;
    assert!(desktop.has_doc()?);
    desktop.key("enter", false)?;
    assert!(desktop.element(CONFIRM_DELETE)?.focused);

    desktop.app.update(|cx| {
        desktop.handle.update(cx, |shell, _, cx| {
            shell.state.store.sqlite_backing = Some(SqliteLazyBacking::new(
                "readonly-preview.affine",
                "preview",
                0,
            ));
            cx.notify();
        })
    })?;
    desktop.frame();
    assert!(desktop.element(CANCEL)?.focused);
    for (key, next) in [
        ("tab", CLOSE),
        ("tab", CANCEL),
        ("shift-tab", CLOSE),
        ("shift-tab", CANCEL),
    ] {
        desktop.key(key, false)?;
        assert!(desktop.element(next)?.focused, "{key}");
        assert!(!desktop.element(CONFIRM_DELETE)?.focused, "{key}");
    }
    desktop.click(CONFIRM_DELETE)?;
    assert!(desktop.has_doc()?);
    desktop.key("enter", false)?;
    assert!(desktop.find(CONFIRM)?.is_none());
    assert!(desktop.has_doc()?);
    Ok(())
}

#[test]
fn trash_confirmation_keeps_actions_visible_and_scrolls_only_the_body() -> Result<()> {
    for (theme, _, _) in THEMES {
        for (width, height) in [(640, 320), (700, 400), (640, 204)] {
            let desktop = Desktop::trash(theme, width, height)?;
            desktop.click(ROW_DELETE)?;
            let card = desktop.element(CONFIRM)?.bounds;
            let cancel = desktop.element(CANCEL)?.bounds;
            let delete = desktop.element(CONFIRM_DELETE)?.bounds;
            assert!(card.y >= 16.0 && card.bottom() <= height as f32 - 16.0);
            assert_eq!(delete.x - cancel.x - cancel.width, 20.0);
            assert_eq!(card.x + card.width - delete.x - delete.width, 24.0);
            assert_eq!(card.bottom() - delete.bottom(), 20.0);
            let body = desktop.element(BODY)?.bounds;
            assert_eq!(body.x - card.x, 24.0);
            assert_eq!(card.width - body.width, 48.0);
            if height == 204 {
                let description = desktop.element(DESCRIPTION)?.bounds;
                assert!(body.height < description.height);
                desktop
                    .window
                    .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                        position: center(body),
                        delta: ScrollDelta::Pixels(point(px(0.0), px(-64.0))),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: Default::default(),
                    }));
                desktop.frame();
                assert!(desktop.element(DESCRIPTION)?.bounds.y < description.y);
                assert_eq!(desktop.element(CONFIRM_DELETE)?.bounds, delete);
            }
            desktop.click(CONFIRM_DELETE)?;
            assert!(!desktop.has_doc()?);
        }
    }
    Ok(())
}

#[test]
fn trash_and_center_peek_tooltips_match_web_geometry_and_pixels() -> Result<()> {
    for (theme, _, fill) in THEMES {
        for (width, split) in [(1280, false), (700, true)] {
            let desktop = Desktop::trash(theme, width, 800)?;
            desktop.open_preview(split)?;
            for (button, tip, label) in [
                (
                    RESTORE,
                    "desktop.trash.footer.restore.tooltip",
                    "Restore it",
                ),
                (
                    DELETE,
                    "desktop.trash.footer.delete.tooltip",
                    "Delete permanently",
                ),
            ] {
                desktop.key("tab", false)?;
                let tip = desktop.element(tip)?;
                assert_eq!(tip.text.as_deref(), Some(label));
                assert_eq!(tip.corner_radius, 4.0);
                desktop.check_tooltip(desktop.element(button)?.bounds, tip.bounds, width, fill)?;
            }
        }

        let shell = Desktop::open(1280, 800, {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_peek_view("doc-arch");
            state
        })?;
        let control = shell.element("desktop.peek.open_split")?.bounds;
        shell.hover(control);
        shell.platform.advance_clock(Duration::from_millis(500));
        shell.frame();
        let tip = shell.element("desktop.peek.control.tooltip")?;
        assert_eq!(tip.text.as_deref(), Some("Open in split view"));
        assert_eq!(tip.corner_radius, 4.0);
        shell.check_tooltip(control, tip.bounds, 1280, fill)?;
    }
    Ok(())
}

#[test]
#[ignore = "writes offscreen evidence to TRASH_EVIDENCE_DIR"]
fn capture_trash_tooltip_and_confirmation() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("TRASH_EVIDENCE_DIR").context("set TRASH_EVIDENCE_DIR")?,
    );
    std::fs::create_dir_all(&dir)?;
    for (theme, name, _) in THEMES {
        let desktop = Desktop::trash(theme, 1280, 800)?;
        desktop.open_preview(false)?;
        desktop.key("tab", false)?;
        desktop.element("desktop.trash.footer.restore.tooltip")?;
        desktop
            .image()?
            .save(dir.join(format!("trash-tooltip-{name}.png")))?;

        let desktop = Desktop::trash(theme, 700, 400)?;
        desktop.open_preview(false)?;
        desktop.key("shift-tab", false)?;
        desktop.key("enter", false)?;
        desktop.element(CONFIRM)?;
        desktop
            .image()?
            .save(dir.join(format!("trash-confirm-{name}.png")))?;
    }
    Ok(())
}

fn center(rect: SnapshotRect) -> ui::Point<ui::Pixels> {
    point(
        px(rect.x + rect.width / 2.0),
        px(rect.y + rect.height / 2.0),
    )
}

struct Desktop {
    platform: std::rc::Rc<HeadlessPlatform>,
    window: HeadlessWindow,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
}

impl Desktop {
    fn trash(theme: ThemeMode, width: u32, height: u32) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::Trash);
        Self::open(width, height, state)
    }

    fn open(width: u32, height: u32, state: DesktopAppState) -> Result<Self> {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx)?;
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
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
            window,
            app,
            handle,
        };
        desktop.frame();
        Ok(desktop)
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn find(&self, id: &str) -> Result<Option<DebugElementSnapshot>> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window.frame_snapshot().elements.get(id).cloned()
            })
        })
    }

    fn element(&self, id: &str) -> Result<DebugElementSnapshot> {
        self.find(id)?.with_context(|| format!("find {id}"))
    }

    fn has_doc(&self) -> Result<bool> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |shell, _, _| shell.state.store.get_doc(DOC).is_some())
        })
    }

    fn click(&self, id: &str) -> Result<()> {
        self.window.simulate_click(center(self.element(id)?.bounds));
        self.frame();
        Ok(())
    }

    fn hover(&self, bounds: SnapshotRect) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: center(bounds),
                ..Default::default()
            }));
        self.frame();
    }

    fn key(&self, key: &'static str, is_held: bool) -> Result<()> {
        self.window
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key)?,
                is_held,
                prefer_character_input: false,
            }));
        self.frame();
        Ok(())
    }

    fn open_preview(&self, split: bool) -> Result<()> {
        let position = center(self.element(OPEN)?.bounds);
        let modifiers = Modifiers {
            shift: split,
            ..Default::default()
        };
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }));
        self.frame();
        self.element(RESTORE)?;
        Ok(())
    }

    fn image(&self) -> Result<image::RgbaImage> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.render_to_image())
        })?
    }

    fn check_tooltip(
        &self,
        button: SnapshotRect,
        tip: SnapshotRect,
        width: u32,
        fill: u8,
    ) -> Result<()> {
        assert!(tip.x >= 0.0 && tip.x + tip.width <= width as f32, "{tip:?}");
        assert!(tip.y >= 0.0, "{tip:?}");
        assert_eq!(button.y - tip.bottom(), 5.0, "{button:?} {tip:?}");
        assert_eq!(tip.height, 32.0);
        let expected_x =
            (button.x + (button.width - tip.width) / 2.0).clamp(0.0, width as f32 - tip.width);
        assert!((tip.x - expected_x).abs() <= 1.0, "{button:?} {tip:?}");

        let image = self.image()?;
        let x = tip.x as u32;
        let y = tip.y as u32;
        assert_eq!(image.get_pixel(x + 6, y + 16).0, [fill, fill, fill, 255]);
        assert!(
            (x + 12..x + tip.width as u32 - 12)
                .any(|x| { (y + 5..y + 27).any(|y| image.get_pixel(x, y).0 == [255; 4]) })
        );
        Ok(())
    }
}
