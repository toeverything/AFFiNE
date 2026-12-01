//! Open the Delete doc confirmation through the topbar menu.

use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts,
    sqlite_loader::SqliteLazyBacking,
};
use affine_store::directory::DocMode;
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, DebugElementSnapshot, FocusHandle,
    HeadlessPlatform, HeadlessWindow, KeyDownEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseUpEvent, PlatformInput, PlatformWindow, ScrollDelta, ScrollEvent,
    SnapshotRect, TouchPhase, Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const MORE: &str = "desktop.topbar.more";
const MENU: &str = "desktop.header.menu";
const TRASH_ROW: &str = "desktop.header.menu.trash";
const CLOSE: &str = "desktop.header.dialog.close";
const CLOSE_ICON: &str = "desktop.header.dialog.close.icon";
const DIALOG: &str = "desktop.header.dialog";
const BODY: &str = "desktop.header.trash.body";
const DESCRIPTION: &str = "desktop.header.trash.description";
const CANCEL: &str = "desktop.header.trash.cancel";
const CONFIRM: &str = "desktop.header.trash.confirm";
const TITLE: &str = concat!(
    "Quarterly planning notes for the design, editor and release teams ",
    "with milestones, open questions and next steps for the spring launch"
);

#[test]
fn header_trash_keeps_the_footer_visible_and_scrolls_only_the_body() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        for (width, height) in [(1280, 800), (640, 204), (320, 460)] {
            let desktop = Desktop::open(theme, width, height)?;
            let card = desktop.element(DIALOG)?;
            let body = desktop.element(BODY)?.bounds;
            let cancel = desktop.element(CANCEL)?;
            let confirm = desktop.element(CONFIRM)?;
            let label = format!("{theme:?} {width}x{height}");

            assert_eq!(
                card.bounds.width,
                ((width - 20) as f32).min(480.0),
                "{label}"
            );
            assert_eq!(card.text.as_deref(), Some("Delete doc?"), "{label}");
            assert_eq!(confirm.text.as_deref(), Some("Delete"));
            assert_eq!(cancel.text.as_deref(), Some("Cancel"));
            for button in [&cancel, &confirm] {
                assert_eq!(button.bounds.height, 28.0, "{label}");
                assert_eq!(button.corner_radius, 8.0, "{label}");
            }
            let (cancel, confirm) = (cancel.bounds, confirm.bounds);
            assert_eq!(
                desktop.element(DESCRIPTION)?.text.as_deref(),
                Some(format!("{TITLE} will be moved to trash").as_str())
            );
            let heading = desktop.element("desktop.header.trash.title")?.bounds;
            let close = desktop.element(CLOSE)?;
            let icon = desktop.element(CLOSE_ICON)?.bounds;
            assert_eq!(close.corner_radius, 4.0, "{label}");
            assert_eq!(close.bounds.width, 24.0, "{label}");
            assert_eq!(close.bounds.height, 24.0, "{label}");
            let close = close.bounds;
            assert_eq!(icon.width, 20.0, "{label}");
            assert_eq!(icon.height, 20.0, "{label}");
            assert_eq!(icon.x - close.x, 2.0, "{label}");
            assert_eq!(icon.y - close.y, 2.0, "{label}");
            assert_eq!(close.y - card.bounds.y, 22.0, "{label}");
            assert_eq!(
                card.bounds.x + card.bounds.width - close.x - close.width,
                20.0,
                "{label}"
            );
            assert!(heading.x + heading.width <= close.x, "{label}");
            assert_eq!(body.y - heading.bottom(), 12.0, "{label}");
            assert_eq!(card.corner_radius, 12.0, "{label}");
            assert!(
                card.bounds.y >= 16.0 && card.bounds.bottom() <= height as f32 - 16.0,
                "{label}"
            );
            assert_eq!(body.x - card.bounds.x, 24.0, "{label}");
            assert_eq!(confirm.x - cancel.x - cancel.width, 20.0, "{label}");
            assert_eq!(
                card.bounds.x + card.bounds.width - confirm.x - confirm.width,
                24.0,
                "{label}"
            );
            assert_eq!(card.bounds.bottom() - confirm.bottom(), 20.0, "{label}");
            assert_eq!(cancel.y - body.bottom(), 40.0, "{label}");

            if height == 204 {
                let description = desktop.element(DESCRIPTION)?.bounds;
                assert!(body.height < description.height, "{label}");
                desktop.scroll(body, -10_000.0);
                assert_eq!(
                    desktop.element(DESCRIPTION)?.bounds.bottom(),
                    body.bottom(),
                    "{label}"
                );
                assert_eq!(desktop.element(CANCEL)?.bounds, cancel, "{label}");
                assert_eq!(desktop.element(CONFIRM)?.bounds, confirm, "{label}");
            }
            desktop.click(CONFIRM)?;
            assert!(desktop.trashed()?);
        }
    }
    Ok(())
}

#[test]
fn header_trash_keeps_keyboard_focus_in_the_dialog() -> Result<()> {
    for (confirm_key, cancel_key) in [("enter", "space"), ("space", "enter")] {
        let desktop = Desktop::open(ThemeMode::Light, 1280, 800)?;
        let confirm = desktop.focus()?;
        assert_ne!(confirm, desktop.opener);
        for (key, held) in [
            (confirm_key, true),
            ("ctrl-enter", false),
            ("shift-space", false),
        ] {
            desktop.key(key, held)?;
            assert!(desktop.find(DIALOG)?.is_some(), "{key}");
            assert_eq!(desktop.focus()?, confirm, "{key}");
            assert!(!desktop.trashed()?);
        }
        let close = desktop.focus_control(CLOSE)?;
        let cancel = desktop.focus_control(CANCEL)?;
        assert_ne!(close, cancel);
        assert_ne!(close, confirm);
        assert_ne!(cancel, confirm);
        let close_bounds = desktop.element(CLOSE)?.bounds;
        let icon_bounds = desktop.element(CLOSE_ICON)?.bounds;
        for (key, next) in [
            ("tab", &confirm),
            ("tab", &close),
            ("tab", &cancel),
            ("tab", &confirm),
            ("shift-tab", &cancel),
            ("shift-tab", &close),
            ("shift-tab", &confirm),
            ("tab", &close),
        ] {
            desktop.key(key, false)?;
            assert_eq!(&desktop.focus()?, next, "{key}");
        }

        assert_eq!(desktop.element(CLOSE)?.bounds, close_bounds);
        assert_eq!(desktop.element(CLOSE_ICON)?.bounds, icon_bounds);
        desktop.key(cancel_key, false)?;
        assert!(desktop.find(DIALOG)?.is_none());
        assert_eq!(desktop.focus()?, desktop.opener);
        assert!(!desktop.trashed()?);

        desktop.open_dialog()?;
        desktop.key("shift-tab", false)?;
        desktop.key(cancel_key, false)?;
        assert!(desktop.find(DIALOG)?.is_none());
        assert_eq!(desktop.focus()?, desktop.opener);
        assert!(!desktop.trashed()?);

        for dismiss in [CLOSE, "desktop.header.dialog.backdrop"] {
            desktop.open_dialog()?;
            if dismiss == CLOSE {
                let card = desktop.element(DIALOG)?.bounds;
                desktop
                    .window
                    .simulate_click(point(px(card.x + card.width - 42.0), px(card.y + 32.0)));
                desktop.frame();
            } else {
                desktop.window.simulate_click(point(px(1.0), px(1.0)));
                desktop.frame();
            }
            assert!(desktop.find(DIALOG)?.is_none());
            assert_eq!(desktop.focus()?, desktop.opener);
            assert!(!desktop.trashed()?);
        }
        desktop.open_dialog()?;
        desktop.key("escape", false)?;
        assert!(desktop.find(DIALOG)?.is_none());
        assert_eq!(desktop.focus()?, desktop.opener);
        assert!(!desktop.trashed()?);

        desktop.open_dialog()?;
        desktop.key(confirm_key, false)?;
        assert!(desktop.find(DIALOG)?.is_none());
        assert!(desktop.trashed()?);
    }
    Ok(())
}

#[test]
fn header_trash_disables_confirmation_when_the_workspace_becomes_read_only() -> Result<()> {
    let desktop = Desktop::open(ThemeMode::Dark, 1280, 800)?;
    desktop.update(|shell, window, cx| {
        assert!(window.frame_snapshot().elements[CONFIRM].interactive);
        shell.state.store.sqlite_backing = Some(SqliteLazyBacking::new(
            "readonly-preview.affine",
            "preview",
            0,
        ));
        cx.notify();
    })?;
    desktop.frame();

    assert!(!desktop.element(CONFIRM)?.interactive);
    let readonly_default = desktop.focus()?;
    desktop.click(CONFIRM)?;
    assert!(desktop.find(DIALOG)?.is_some());
    let close = desktop.focus_control(CLOSE)?;
    let cancel = desktop.focus_control(CANCEL)?;
    assert_eq!(readonly_default, cancel);
    for (key, next) in [
        ("tab", &close),
        ("tab", &cancel),
        ("shift-tab", &close),
        ("shift-tab", &cancel),
    ] {
        desktop.key(key, false)?;
        assert_eq!(&desktop.focus()?, next, "{key}");
    }
    desktop.key("space", false)?;
    assert!(desktop.find(DIALOG)?.is_none());
    assert_eq!(desktop.focus()?, desktop.opener);
    assert!(!desktop.trashed()?);
    Ok(())
}

#[test]
fn header_trash_falls_back_to_untitled() -> Result<()> {
    for title in ["", "   "] {
        let desktop = Desktop::with_title(ThemeMode::Light, 1280, 800, title)?;
        desktop.open_dialog()?;
        assert_eq!(
            desktop.element(DESCRIPTION)?.text.as_deref(),
            Some("Untitled will be moved to trash")
        );
    }
    Ok(())
}

#[test]
#[ignore = "writes offscreen PNGs to HEADER_TRASH_EVIDENCE_DIR"]
fn capture_header_trash_confirmation() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("HEADER_TRASH_EVIDENCE_DIR").context("set HEADER_TRASH_EVIDENCE_DIR")?,
    );
    std::fs::create_dir_all(&dir)?;
    let baseline = std::env::var_os("HEADER_TRASH_EVIDENCE_BASELINE").is_some();
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        for (width, height) in [(1280, 800), (640, 204)] {
            let initial_height = if baseline { 800 } else { height };
            let desktop = Desktop::with_title(theme, width, initial_height, TITLE)?;
            desktop.click(MORE)?;
            desktop.reveal_trash_row()?;
            if !baseline && height == 204 {
                desktop
                    .image()?
                    .save(dir.join(format!("header-trash-menu-{name}.png")))?;
            }
            desktop.click(TRASH_ROW)?;
            // The baseline menu cannot scroll to the row in a short window.
            if baseline && height != initial_height {
                desktop.resize(width, height)?;
            }
            let card = desktop.element(DIALOG)?.bounds;
            println!("{width}x{height} {name}: {card:?}");
            desktop
                .image()?
                .save(dir.join(format!("header-trash-{width}x{height}-{name}.png")))?;
        }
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
    opener: FocusHandle,
    doc: String,
}

impl Desktop {
    fn open(theme: ThemeMode, width: u32, height: u32) -> Result<Self> {
        let desktop = Self::with_title(theme, width, height, TITLE)?;
        desktop.open_dialog()?;
        Ok(desktop)
    }

    fn with_title(theme: ThemeMode, width: u32, height: u32, title: &str) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-04");
        let doc = state
            .store
            .create_doc(title, DocMode::Page, None, 1_900_000_000_000);
        state.navigate_active_pane(DesktopRoute::Doc(doc.clone()));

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
        window.request_frame();
        platform.run_until_parked();
        let opener = app
            .update(|cx| handle.update(cx, |_, window, cx| window.focused(cx)))?
            .context("shell focus")?;
        let mut desktop = Self {
            platform,
            window,
            app,
            handle,
            opener,
            doc,
        };
        desktop.click(MORE)?;
        desktop.key("escape", false)?;
        desktop.opener = desktop.focus()?;
        Ok(desktop)
    }

    fn resize(&self, width: u32, height: u32) -> Result<()> {
        self.window
            .clone()
            .resize(size(px(width as f32), px(height as f32)));
        self.frame();
        assert_eq!(
            self.update(|_, window, _| window.viewport_size())?,
            size(px(width as f32), px(height as f32))
        );
        Ok(())
    }

    fn reveal_trash_row(&self) -> Result<()> {
        let initial = self.element(TRASH_ROW)?;
        if initial.bounds.bottom() > initial.content_mask.bottom() {
            self.scroll(self.element(MENU)?.bounds, -10_000.0);
            let row = self.element(TRASH_ROW)?;
            assert!(row.bounds.y < initial.bounds.y);
            assert!(row.bounds.y >= row.content_mask.y);
            assert!(row.bounds.bottom() <= row.content_mask.bottom());
        }
        Ok(())
    }

    fn open_dialog(&self) -> Result<()> {
        self.click(MORE)?;
        self.reveal_trash_row()?;
        self.click(TRASH_ROW)?;
        self.element(DIALOG)?;
        Ok(())
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut ui::Context<DesktopShellView>) -> R,
    ) -> Result<R> {
        self.app.update(|cx| self.handle.update(cx, f))
    }

    fn trashed(&self) -> Result<bool> {
        self.update(|shell, _, _| {
            shell
                .state
                .store
                .get_doc(&self.doc)
                .is_some_and(|entry| entry.meta.trashed)
        })
    }

    fn focus(&self) -> Result<FocusHandle> {
        self.update(|_, window, cx| window.focused(cx))?
            .context("focused control")
    }

    fn find(&self, id: &str) -> Result<Option<DebugElementSnapshot>> {
        self.update(|_, window, _| window.frame_snapshot().elements.get(id).cloned())
    }

    fn element(&self, id: &str) -> Result<DebugElementSnapshot> {
        self.find(id)?.with_context(|| format!("find {id}"))
    }

    fn click(&self, id: &str) -> Result<()> {
        self.window.simulate_click(center(self.element(id)?.bounds));
        self.frame();
        Ok(())
    }

    fn scroll(&self, bounds: SnapshotRect, delta: f32) {
        self.window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: center(bounds),
                delta: ScrollDelta::Pixels(point(px(0.0), px(delta))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: Default::default(),
            }));
        self.frame();
    }

    fn focus_control(&self, id: &str) -> Result<FocusHandle> {
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: center(self.element(id)?.bounds),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        let focus = self.focus()?;
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(1.0), px(1.0)),
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        self.frame();
        Ok(focus)
    }

    fn image(&self) -> Result<image::RgbaImage> {
        self.update(|_, window, _| window.render_to_image())?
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
}
