//! The document explorer `Delete doc?` confirmation against the Web 0.27.5 confirm modal.

use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts,
    sqlite_loader::SqliteLazyBacking,
};
use affine_store::directory::DocMode;
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, DebugElementSnapshot, HeadlessPlatform,
    HeadlessWindow, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    PlatformInput, ScrollDelta, ScrollEvent, SnapshotRect, TouchPhase, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const PROMPT: &str = "desktop.trash_prompt";
const PROMPT_CLOSE: &str = "desktop.trash_prompt.close";
const PROMPT_BODY: &str = "desktop.trash_prompt.body";
const PROMPT_DESCRIPTION: &str = "desktop.trash_prompt.description";
const PROMPT_CANCEL: &str = "desktop.trash_prompt.cancel";
const PROMPT_DELETE: &str = "desktop.trash_prompt.confirm";
const LONG_TITLE: &str =
    "Quarterly planning notes for the design, editor, sync and release teams of the next cycle";

#[test]
fn explorer_trash_prompt_traps_focus_and_dispatches_each_key_once() -> Result<()> {
    for (key, cancel_key) in [("enter", "space"), ("space", "enter")] {
        let (desktop, doc) = Desktop::explorer(ThemeMode::Light, 1280, 800)?;
        desktop.open_prompt(&doc)?;
        assert!(desktop.element(PROMPT_DELETE)?.focused);
        for ignored in [key, "ctrl-a", "ctrl-enter", "shift-space"] {
            desktop.key(ignored, ignored == key)?;
            assert!(desktop.element(PROMPT_DELETE)?.focused, "{ignored}");
            assert!(!desktop.trashed(&doc)?, "{ignored}");
        }
        for (tab, next) in [
            ("tab", PROMPT_CLOSE),
            ("tab", PROMPT_CANCEL),
            ("tab", PROMPT_DELETE),
            ("shift-tab", PROMPT_CANCEL),
            ("shift-tab", PROMPT_CLOSE),
            ("shift-tab", PROMPT_DELETE),
        ] {
            desktop.key(tab, false)?;
            for id in [PROMPT_CLOSE, PROMPT_CANCEL, PROMPT_DELETE] {
                assert_eq!(desktop.element(id)?.focused, id == next, "{tab} {id}");
            }
        }

        desktop.key("shift-tab", false)?;
        desktop.key(cancel_key, false)?;
        assert!(desktop.find(PROMPT)?.is_none());
        assert!(!desktop.trashed(&doc)?);

        desktop.open_prompt(&doc)?;
        desktop.key("escape", false)?;
        assert!(desktop.find(PROMPT)?.is_none());
        assert!(!desktop.trashed(&doc)?);

        desktop.open_prompt(&doc)?;
        desktop.key(key, false)?;
        assert!(desktop.find(PROMPT)?.is_none());
        assert!(desktop.trashed(&doc)?);
    }
    Ok(())
}

#[test]
fn explorer_trash_prompt_returns_focus_to_the_selection_on_cancel() -> Result<()> {
    for cancel in ["escape", "enter"] {
        let (desktop, doc) = Desktop::explorer(ThemeMode::Light, 1280, 800)?;
        desktop.shift_click(&format!("desktop.list.doc.{doc}"))?;
        desktop.click("desktop.explorer.trash")?;
        if cancel == "enter" {
            desktop.key("shift-tab", false)?;
            assert!(desktop.element(PROMPT_CANCEL)?.focused);
        }
        desktop.key(cancel, false)?;
        assert!(desktop.find(PROMPT)?.is_none(), "{cancel}");
        // The explorer has the focus again, so its own Escape ends the selection.
        assert!(
            desktop.find("desktop.explorer.selected")?.is_some(),
            "{cancel}"
        );
        desktop.key("escape", false)?;
        assert!(
            desktop.find("desktop.explorer.selected")?.is_none(),
            "{cancel}"
        );
        assert!(!desktop.trashed(&doc)?);
    }
    Ok(())
}

#[test]
fn explorer_trash_prompt_blocks_delete_in_readonly_workspace() -> Result<()> {
    let (desktop, doc) = Desktop::explorer(ThemeMode::Dark, 1280, 800)?;
    desktop.open_prompt(&doc)?;
    desktop.read_mut(|shell| {
        shell.state.store.sqlite_backing = Some(SqliteLazyBacking::new(
            "readonly-preview.affine",
            "preview",
            0,
        ));
    })?;
    for (key, next) in [
        ("tab", PROMPT_CLOSE),
        ("tab", PROMPT_CANCEL),
        ("shift-tab", PROMPT_CLOSE),
        ("shift-tab", PROMPT_CANCEL),
    ] {
        desktop.key(key, false)?;
        assert!(desktop.element(next)?.focused, "{key}");
        assert!(!desktop.element(PROMPT_DELETE)?.focused, "{key}");
    }
    desktop.click(PROMPT_DELETE)?;
    assert!(desktop.find(PROMPT)?.is_some());
    desktop.key("enter", false)?;
    assert!(desktop.find(PROMPT)?.is_none());
    assert!(!desktop.trashed(&doc)?);
    Ok(())
}

#[test]
fn explorer_trash_prompt_matches_confirm_modal_and_scrolls_only_the_body() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        for (width, height) in [(1280, 800), (700, 400), (640, 204)] {
            let (desktop, doc) = Desktop::explorer(theme, width, height)?;
            desktop.open_prompt(&doc)?;
            let card = desktop.element(PROMPT)?.bounds;
            let cancel = desktop.element(PROMPT_CANCEL)?.bounds;
            let delete = desktop.element(PROMPT_DELETE)?.bounds;
            let body = desktop.element(PROMPT_BODY)?.bounds;
            let label = format!("{theme:?} {width}x{height}");
            assert_eq!(card.width, ((width - 20) as f32).min(480.0), "{label}");
            assert!(
                card.y >= 16.0 && card.bottom() <= height as f32 - 16.0,
                "{label}"
            );
            assert_eq!(delete.x - cancel.x - cancel.width, 20.0, "{label}");
            assert_eq!(
                card.x + card.width - delete.x - delete.width,
                24.0,
                "{label}"
            );
            assert_eq!(card.bottom() - delete.bottom(), 20.0, "{label}");
            assert_eq!(body.x - card.x, 24.0, "{label}");
            assert_eq!(card.width - body.width, 48.0, "{label}");
            if height == 204 {
                let description = desktop.element(PROMPT_DESCRIPTION)?.bounds;
                assert!(body.height < description.height, "{label}");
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
                assert!(desktop.element(PROMPT_DESCRIPTION)?.bounds.y < description.y);
                assert_eq!(desktop.element(PROMPT_DELETE)?.bounds, delete);
            }
            desktop.click(PROMPT_DELETE)?;
            assert!(desktop.trashed(&doc)?, "{label}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "writes offscreen evidence to TRASH_PROMPT_EVIDENCE_DIR"]
fn capture_explorer_trash_confirmation() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("TRASH_PROMPT_EVIDENCE_DIR").context("set TRASH_PROMPT_EVIDENCE_DIR")?,
    );
    std::fs::create_dir_all(&dir)?;
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let (desktop, doc) = Desktop::explorer(theme, 1280, 800)?;
        desktop.open_prompt(&doc)?;
        desktop
            .image()?
            .save(dir.join(format!("trash-prompt-1280x800-{name}.png")))?;
        let (desktop, doc) = Desktop::explorer(theme, 640, 204)?;
        desktop.open_prompt(&doc)?;
        desktop.key("tab", false)?;
        desktop
            .image()?
            .save(dir.join(format!("trash-prompt-640x204-{name}.png")))?;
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
    /// All Docs with one new document on top whose long title wraps in the confirmation.
    fn explorer(theme: ThemeMode, width: u32, height: u32) -> Result<(Self, String)> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        let doc = state
            .store
            .create_doc(LONG_TITLE, DocMode::Page, None, 1_900_000_000_000);
        state.navigate_active_pane(DesktopRoute::AllDocs);
        Ok((Self::open(width, height, state)?, doc))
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

    fn read<R>(&self, read: impl FnOnce(&DesktopShellView) -> R) -> Result<R> {
        self.app
            .update(|cx| self.handle.update(cx, |shell, _, _| read(shell)))
    }

    fn read_mut(&self, update: impl FnOnce(&mut DesktopShellView)) -> Result<()> {
        self.app.update(|cx| {
            self.handle.update(cx, |shell, _, cx| {
                update(shell);
                cx.notify();
            })
        })?;
        self.frame();
        Ok(())
    }

    fn trashed(&self, doc: &str) -> Result<bool> {
        self.read(|shell| {
            shell
                .state
                .store
                .get_doc(doc)
                .is_some_and(|entry| entry.meta.trashed)
        })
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

    fn click(&self, id: &str) -> Result<()> {
        self.window.simulate_click(center(self.element(id)?.bounds));
        self.frame();
        Ok(())
    }

    /// `Shift+Click`, which starts select mode from a document row.
    fn shift_click(&self, id: &str) -> Result<()> {
        let position = center(self.element(id)?.bounds);
        let modifiers = Modifiers {
            shift: true,
            ..Modifiers::default()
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
        Ok(())
    }

    fn open_prompt(&self, doc: &str) -> Result<()> {
        let position = center(self.element(&format!("desktop.list.doc.{doc}"))?.bounds);
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        self.frame();
        self.click("desktop.explorer.menu.trash")?;
        self.element(PROMPT)?;
        Ok(())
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

    fn image(&self) -> Result<image::RgbaImage> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.render_to_image())
        })?
    }
}
