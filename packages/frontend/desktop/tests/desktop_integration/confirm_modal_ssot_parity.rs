//! The header, explorer and Trash delete confirmations against the Web 0.27.5 `ConfirmModal`.

use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts,
    sqlite_loader::SqliteLazyBacking,
};
use affine_store::directory::DocMode;
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, DebugElementSnapshot, FocusHandle,
    HeadlessPlatform, HeadlessWindow, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, PlatformWindow, SnapshotRect, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const TITLE: &str = concat!(
    "Quarterly planning notes for the design, editor and release teams ",
    "with milestones, open questions and next steps for the spring launch"
);
const TRASHED: &str = "doc-legacy-draft";

/// The three confirmations, each with its prefix and the label of its confirm button.
#[derive(Clone, Copy, Debug)]
enum Confirm {
    Header,
    Explorer,
    Trash,
}

struct Ids {
    dialog: &'static str,
    close: &'static str,
    cancel: &'static str,
    confirm: &'static str,
    label: &'static str,
}

impl Confirm {
    const ALL: [Self; 3] = [Self::Header, Self::Explorer, Self::Trash];

    fn ids(self) -> Ids {
        match self {
            Self::Header => Ids {
                dialog: "desktop.header.dialog",
                close: "desktop.header.dialog.close",
                cancel: "desktop.header.trash.cancel",
                confirm: "desktop.header.trash.confirm",
                label: "Delete",
            },
            Self::Explorer => Ids {
                dialog: "desktop.trash_prompt",
                close: "desktop.trash_prompt.close",
                cancel: "desktop.trash_prompt.cancel",
                confirm: "desktop.trash_prompt.confirm",
                label: "Delete",
            },
            Self::Trash => Ids {
                dialog: "desktop.trash.confirm",
                close: "desktop.trash.confirm.close",
                cancel: "desktop.trash.confirm.cancel",
                confirm: "desktop.trash.confirm.delete",
                label: "Delete permanently",
            },
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Explorer => "explorer",
            Self::Trash => "trash",
        }
    }
}

#[test]
fn confirmations_share_the_web_card_close_button_and_footer() -> Result<()> {
    let themes = [
        (
            ThemeMode::Light,
            [251, 251, 252],
            [255, 255, 255],
            [237, 63, 63],
        ),
        (ThemeMode::Dark, [30, 30, 30], [50, 50, 50], [200, 48, 48]),
    ];
    for confirm in Confirm::ALL {
        let ids = confirm.ids();
        for (theme, panel_fill, cancel_fill, confirm_fill) in themes {
            for (width, height) in [(1280, 800), (640, 204)] {
                let desktop = Desktop::open(confirm, theme, width, height)?;
                let label = format!("{confirm:?} {theme:?} {width}x{height}");
                let card = desktop.element(ids.dialog)?;
                let close = desktop.element(ids.close)?;
                let cancel = desktop.element(ids.cancel)?;
                let accept = desktop.element(ids.confirm)?;
                assert_eq!(
                    card.bounds.width,
                    ((width - 20) as f32).min(480.0),
                    "{label}"
                );
                assert_eq!(card.corner_radius, 12.0, "{label}");
                assert!(card.bounds.y >= 16.0, "{label}");
                assert!(card.bounds.bottom() <= height as f32 - 16.0, "{label}");
                assert_eq!(close.text.as_deref(), Some("Close"), "{label}");
                assert_eq!(close.corner_radius, 4.0, "{label}");
                assert_eq!((close.bounds.width, close.bounds.height), (24.0, 24.0));
                assert_eq!(close.bounds.y - card.bounds.y, 22.0, "{label}");
                assert_eq!(card.bounds.right() - close.bounds.right(), 20.0, "{label}");
                assert_eq!(cancel.text.as_deref(), Some("Cancel"), "{label}");
                assert_eq!(accept.text.as_deref(), Some(ids.label), "{label}");
                for button in [&cancel, &accept] {
                    assert_eq!(button.bounds.height, 28.0, "{label}");
                    assert_eq!(button.corner_radius, 8.0, "{label}");
                }
                let (cancel, accept) = (cancel.bounds, accept.bounds);
                assert_eq!(accept.x - cancel.right(), 20.0, "{label}");
                assert_eq!(card.bounds.right() - accept.right(), 24.0, "{label}");
                assert_eq!(card.bounds.bottom() - accept.bottom(), 20.0, "{label}");

                let image = desktop.image()?;
                for (x, y, fill) in [
                    (
                        card.bounds.x as u32 + 12,
                        card.bounds.y as u32 + 24,
                        panel_fill,
                    ),
                    (cancel.x as u32 + 4, cancel.y as u32 + 14, cancel_fill),
                    (accept.x as u32 + 4, accept.y as u32 + 14, confirm_fill),
                ] {
                    let pixel = image.get_pixel(x, y).0;
                    assert_eq!(pixel[..3], fill, "{label} ({x}, {y})");
                }
            }
        }
    }
    Ok(())
}

#[test]
fn confirmations_move_the_one_pixel_focus_ring_without_resizing_buttons() -> Result<()> {
    const RING: [u8; 3] = [30, 150, 235];
    for confirm in Confirm::ALL {
        let ids = confirm.ids();
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let desktop = Desktop::open(confirm, theme, 1280, 800)?;
            let buttons = [ids.close, ids.cancel, ids.confirm];
            let bounds = buttons.map(|id| desktop.element(id).map(|element| element.bounds));
            let [close, cancel, accept] = bounds;
            let bounds = [close?, cancel?, accept?];
            let unfocused = desktop.image()?;
            for focused in buttons {
                desktop.key("tab", false)?;
                let image = desktop.image()?;
                for (id, bounds) in buttons.into_iter().zip(bounds) {
                    assert_eq!(
                        desktop.element(id)?.bounds,
                        bounds,
                        "{confirm:?} {theme:?} {id}"
                    );
                    let x = (bounds.x + bounds.width / 2.0) as u32;
                    let y = bounds.y as u32;
                    let outer = image.get_pixel(x, y - 1).0;
                    let fill_x = bounds.x as u32 + 4;
                    let fill_y = (bounds.y + bounds.height / 2.0) as u32;
                    assert_eq!(
                        image.get_pixel(fill_x, fill_y),
                        unfocused.get_pixel(fill_x, fill_y),
                        "{confirm:?} {theme:?} {id}"
                    );
                    assert_eq!(
                        outer[..3] == RING,
                        id == focused,
                        "{confirm:?} {theme:?} {id} {outer:?}"
                    );
                    assert_ne!(
                        image.get_pixel(x, y - 2).0[..3],
                        RING,
                        "{confirm:?} {theme:?} {id}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn confirmations_cycle_close_cancel_and_confirm_and_dispatch_each_key_once() -> Result<()> {
    for confirm in Confirm::ALL {
        let ids = confirm.ids();
        for (key, cancel_key) in [("enter", "space"), ("space", "enter")] {
            let desktop = Desktop::open(confirm, ThemeMode::Light, 1280, 800)?;
            let label = format!("{confirm:?} {key}");
            let [close, cancel, accept] = desktop.buttons(&ids)?;
            assert_eq!(desktop.focus()?, accept, "{label}");
            for ignored in [key, "ctrl-enter", "shift-space"] {
                desktop.key(ignored, ignored == key)?;
                assert_eq!(desktop.focus()?, accept, "{label} {ignored}");
                assert!(!desktop.deleted(confirm)?, "{label} {ignored}");
            }
            for (tab, next) in [
                ("tab", &close),
                ("tab", &cancel),
                ("tab", &accept),
                ("shift-tab", &cancel),
                ("shift-tab", &close),
                ("shift-tab", &accept),
                ("tab", &close),
            ] {
                desktop.key(tab, false)?;
                assert_eq!(&desktop.focus()?, next, "{label} {tab}");
            }
            desktop.key(cancel_key, false)?;
            assert!(desktop.find(ids.dialog)?.is_none(), "{label}");
            assert!(!desktop.deleted(confirm)?, "{label}");

            let desktop = Desktop::open(confirm, ThemeMode::Light, 1280, 800)?;
            desktop.click(ids.close)?;
            assert!(desktop.find(ids.dialog)?.is_none(), "{label}");
            assert!(!desktop.deleted(confirm)?, "{label}");

            let desktop = Desktop::open(confirm, ThemeMode::Light, 1280, 800)?;
            desktop.key(key, false)?;
            assert!(desktop.find(ids.dialog)?.is_none(), "{label}");
            assert!(desktop.deleted(confirm)?, "{label}");
        }
    }
    Ok(())
}

#[test]
fn confirmations_cycle_close_and_cancel_in_a_read_only_workspace() -> Result<()> {
    for confirm in Confirm::ALL {
        let ids = confirm.ids();
        let desktop = Desktop::open(confirm, ThemeMode::Dark, 1280, 800)?;
        desktop.update(|shell| {
            shell.state.store.sqlite_backing = Some(SqliteLazyBacking::new(
                "readonly-preview.affine",
                "preview",
                0,
            ));
        })?;
        let label = format!("{confirm:?}");
        assert!(!desktop.element(ids.confirm)?.interactive, "{label}");
        let [close, cancel, _] = desktop.buttons(&ids)?;
        for (tab, next) in [
            ("tab", &close),
            ("tab", &cancel),
            ("shift-tab", &close),
            ("shift-tab", &cancel),
        ] {
            desktop.key(tab, false)?;
            assert_eq!(&desktop.focus()?, next, "{label} {tab}");
        }
        desktop.click(ids.confirm)?;
        assert!(desktop.find(ids.dialog)?.is_some(), "{label}");
        desktop.key("enter", false)?;
        assert!(desktop.find(ids.dialog)?.is_none(), "{label}");
        assert!(!desktop.deleted(confirm)?, "{label}");
    }
    Ok(())
}

#[test]
#[ignore = "writes offscreen PNGs to CONFIRM_EVIDENCE_DIR"]
fn capture_confirmations() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("CONFIRM_EVIDENCE_DIR").context("set CONFIRM_EVIDENCE_DIR")?,
    );
    std::fs::create_dir_all(&dir)?;
    for confirm in Confirm::ALL {
        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            for (width, height) in [(1280, 800), (640, 204)] {
                let desktop = Desktop::open(confirm, theme, width, height)?;
                desktop
                    .image()?
                    .save(dir.join(format!("{}-{width}x{height}-{name}.png", confirm.name())))?;
            }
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
    doc: String,
}

impl Desktop {
    /// Opens `confirm` in a 1280x800 window over the synthetic showcase, then resizes the window.
    fn open(confirm: Confirm, theme: ThemeMode, width: u32, height: u32) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-04");
        let created = state
            .store
            .create_doc(TITLE, DocMode::Page, None, 1_900_000_000_000);
        let (route, doc) = match confirm {
            Confirm::Header => (DesktopRoute::Doc(created.clone()), created),
            Confirm::Explorer => (DesktopRoute::AllDocs, created),
            Confirm::Trash => (DesktopRoute::Trash, TRASHED.to_owned()),
        };
        state.navigate_active_pane(route);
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
            window,
            app,
            handle,
            doc,
        };
        desktop.frame();
        match confirm {
            Confirm::Header => {
                desktop.click("desktop.topbar.more")?;
                desktop.click("desktop.header.menu.trash")?;
                desktop.frame();
            }
            Confirm::Explorer => {
                desktop.press(
                    &format!("desktop.list.doc.{}", desktop.doc),
                    MouseButton::Right,
                )?;
                desktop.click("desktop.explorer.menu.trash")?;
            }
            Confirm::Trash => desktop.click(&format!("desktop.trash.delete.{TRASHED}"))?,
        }
        if (width, height) != (1280, 800) {
            desktop
                .window
                .clone()
                .resize(size(px(width as f32), px(height as f32)));
            desktop.frame();
        }
        desktop.element(confirm.ids().dialog)?;
        Ok(desktop)
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn update(&self, update: impl FnOnce(&mut DesktopShellView)) -> Result<()> {
        self.app.update(|cx| {
            self.handle.update(cx, |shell, _, cx| {
                update(shell);
                cx.notify();
            })
        })?;
        self.frame();
        Ok(())
    }

    /// Whether `confirm` moved the document to Trash, or deleted it from Trash.
    fn deleted(&self, confirm: Confirm) -> Result<bool> {
        self.app.update(|cx| {
            self.handle.update(cx, |shell, _, _| {
                let doc = shell.state.store.get_doc(&self.doc);
                match confirm {
                    Confirm::Trash => doc.is_none(),
                    Confirm::Header | Confirm::Explorer => doc.is_some_and(|doc| doc.meta.trashed),
                }
            })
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

    fn focus(&self) -> Result<FocusHandle> {
        self.app
            .update(|cx| self.handle.update(cx, |_, window, cx| window.focused(cx)))?
            .context("focused control")
    }

    /// The focus handles of `Close`, `Cancel` and the confirm button. A press on each one takes
    /// the focus, and then the focus goes back to where it was.
    fn buttons(&self, ids: &Ids) -> Result<[FocusHandle; 3]> {
        let focus = self.focus()?;
        let mut handles = Vec::new();
        for id in [ids.close, ids.cancel, ids.confirm] {
            self.window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: center(self.element(id)?.bounds),
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            handles.push(self.focus()?);
            self.window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: point(px(1.0), px(1.0)),
                    modifiers: Default::default(),
                    click_count: 1,
                }));
            self.frame();
        }
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, cx| window.focus(&focus, cx))
        })?;
        self.frame();
        handles
            .try_into()
            .map_err(|_| anyhow::anyhow!("three focus handles"))
    }

    fn press(&self, id: &str, button: MouseButton) -> Result<()> {
        let position = center(self.element(id)?.bounds);
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers: Default::default(),
                click_count: 1,
            }));
        self.frame();
        Ok(())
    }

    fn click(&self, id: &str) -> Result<()> {
        self.press(id, MouseButton::Left)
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
