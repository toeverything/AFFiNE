//! Web `0.27.5` parity of the top bar `Share` button and the `Storage` and `About` settings
//! pages.

use std::rc::Rc;

use affine_client::WorkspaceSession;
use affine_desktop::{
    DesktopAppState, DesktopShellView, LocalDocStore, StoredWorkspaces, palette_for,
    register_desktop_fonts, sqlite_loader::SqliteLazyBacking,
};
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow, Rgba,
    SnapshotRect, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const THEMES: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];
const SHARE: &str = "desktop.topbar.share";
const PAGES: [&str; 2] = ["desktop.settings.storage", "desktop.settings.about"];

#[test]
fn share_button_matches_web_primary_button_geometry() -> Result<()> {
    for theme in THEMES {
        let desktop = Desktop::open(theme, false)?;
        let share = desktop.bounds(SHARE)?;
        let image = desktop.image()?;
        let accent = Rgba::from(palette_for(theme).accent);
        let accent = [accent.r, accent.g, accent.b].map(|c| (c * 255.0).round() as u8);
        let rgb = |dx: f32, dy: f32| {
            let pixel = image
                .get_pixel((share.x + dx) as u32, (share.y + dy) as u32)
                .0;
            [pixel[0], pixel[1], pixel[2]]
        };
        assert_eq!(share.height, 32.0, "{theme:?} share height");
        // (2, 2) lies inside a 6px corner and outside an 8px corner.
        let middle = share.height / 2.0;
        for (dx, dy, filled) in [
            (3.0, middle, true),
            (share.width - 3.0, middle, true),
            (2.0, 2.0, false),
            (share.width - 3.0, 2.0, false),
            (2.0, share.height - 3.0, false),
            (share.width - 3.0, share.height - 3.0, false),
        ] {
            let pixel = rgb(dx, dy);
            let close = pixel.iter().zip(accent).all(|(&a, b)| a.abs_diff(b) <= 2);
            assert_eq!(
                close, filled,
                "{theme:?} share pixel at ({dx}, {dy}): {pixel:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn storage_and_about_pages_pass_the_frame_audit() -> Result<()> {
    for theme in THEMES {
        let desktop = Desktop::open(theme, true)?;
        for page in PAGES {
            desktop.click(page)?;
            // `ScrollBody::prepaint` requests a follow-up frame when the page's scroll range changes.
            desktop.frame();
            let title = desktop.bounds(&format!("{page}.title"))?;
            let modal = desktop.bounds("desktop.settings.modal")?;
            assert!(title.x >= modal.x && title.x + title.width <= modal.x + modal.width);
            if page == "desktop.settings.about" {
                let pane = desktop.bounds("desktop.settings.scroll")?;
                desktop
                    .window
                    .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                        position: point(
                            px(pane.x + pane.width / 2.0),
                            px(pane.y + pane.height / 2.0),
                        ),
                        delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-4000.0))),
                        modifiers: ui::Modifiers::default(),
                        touch_phase: ui::TouchPhase::Moved,
                        source: ui::ScrollSource::Pointer,
                    }));
                desktop.frame();
                for id in [
                    "desktop.settings.about.privacy",
                    "desktop.settings.about.terms",
                ] {
                    let link = desktop.bounds(id)?;
                    assert!(link.y >= pane.y && link.y + link.height <= pane.y + pane.height);
                }
            }
            let violations = desktop.app.update(|cx| {
                desktop.handle.update(cx, |_, window, _| {
                    ui::audit_frame_snapshot(window.frame_snapshot())
                        .into_iter()
                        .filter(|v| v.element_id.starts_with("desktop.settings."))
                        .collect::<Vec<_>>()
                })
            })?;
            assert!(violations.is_empty(), "{theme:?} {page}: {violations:?}");
        }
    }
    Ok(())
}

/// The storage panel of the web `Storage` page states what saves the active workspace of each
/// Web Desktop entry: the in-memory showcase, the IndexedDB store, and a read-only backup.
#[test]
fn storage_page_reports_what_saves_the_active_workspace() -> Result<()> {
    const MEMORY: &str = "is an in-memory session\nThis session is not connected to storage. When it ends, your changes are lost.";
    const DEVICE: &str = "is saved on this device\nChanges are saved on this device only. They do not sync to AFFiNE Cloud.";
    const BACKUP: &str = "Read-only SQLite backup\nThis workspace opens from a backup file. Changes are not saved to it.";
    for (host, index, expected) in [
        (Host::Memory, 0, MEMORY),
        (Host::Memory, 1, MEMORY),
        (Host::Local, 0, DEVICE),
        (Host::Local, 1, DEVICE),
        (Host::Backup, 0, BACKUP),
    ] {
        let (mut state, sessions) = match host {
            Host::Local => DesktopAppState::open_local(
                &StoredWorkspaces::new(),
                ThemeMode::Light,
                "2026-12-04",
                1_000,
            )?,
            Host::Memory | Host::Backup => (
                DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04"),
                Vec::new(),
            ),
        };
        if host == Host::Backup {
            state.store.sqlite_backing = Some(SqliteLazyBacking::new("backup.affine", "backup", 0));
        }
        state.switch_workspace(index);
        let name = state.store.active_workspace().name.clone();
        state.open_settings();
        let desktop = Desktop::open_state(state, (host == Host::Local).then_some(sessions))?;
        desktop.click("desktop.settings.storage")?;
        let text = desktop.text("desktop.settings.storage.panel")?;
        let case = format!("{host:?} workspace {index}");
        match host {
            Host::Backup => assert_eq!(text, expected, "{case}"),
            Host::Memory | Host::Local => {
                assert_eq!(text, format!("{name} {expected}"), "{case}")
            }
        }
        for claim in ["synced with AFFiNE Cloud", "other devices"] {
            assert!(!text.contains(claim), "{case}: {text}");
        }
        if host == Host::Memory {
            assert!(!text.contains("is saved"), "{case}: {text}");
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Host {
    /// Web Desktop without IndexedDB: the showcase in memory only.
    Memory,
    /// Web Desktop with its IndexedDB store.
    Local,
    /// A read-only SQLite backup.
    Backup,
}

/// A local store that keeps nothing, for a shell bound to local workspaces.
struct NullStore;

impl LocalDocStore for NullStore {
    fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
    fn delete_doc(&self, _: &str, _: &str) {}
    fn set_route(&self, _: &str, _: Option<&str>) {}
}

#[test]
#[ignore = "writes offscreen evidence to SETTINGS_EVIDENCE_DIR"]
fn capture_share_storage_and_about() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("SETTINGS_EVIDENCE_DIR").context("set SETTINGS_EVIDENCE_DIR")?,
    );
    std::fs::create_dir_all(&dir)?;
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let desktop = Desktop::open(theme, false)?;
        let share = desktop.bounds(SHARE)?;
        let (x, y) = ((share.x - 24.0) as u32, (share.y - 8.0) as u32);
        let crop = image::imageops::crop_imm(&desktop.image()?, x, y, 128, 48).to_image();
        image::imageops::resize(&crop, 512, 192, image::imageops::FilterType::Nearest)
            .save(dir.join(format!("share-{name}.png")))?;
        let desktop = Desktop::open(theme, true)?;
        for page in PAGES {
            desktop.click(page)?;
            let file = page.rsplit('.').next().context("page name")?;
            desktop
                .image()?
                .save(dir.join(format!("settings-{file}-{name}.png")))?;
        }
    }
    Ok(())
}

struct Desktop {
    platform: std::rc::Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Desktop {
    fn open(theme: ThemeMode, settings: bool) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-03");
        state.open_doc_in_active_pane("doc-arch");
        if settings {
            state.open_settings();
        }
        Self::open_state(state, None)
    }

    /// Open `state`, with the shell bound to `local` sessions when they are given.
    fn open_state(
        state: DesktopAppState,
        local: Option<Vec<(String, WorkspaceSession)>>,
    ) -> Result<Self> {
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
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = DesktopShellView::new(state, cx);
                        if let Some(sessions) = local {
                            view.bind_local_workspaces(sessions, Rc::new(NullStore), 1_000, cx);
                        }
                        view
                    })
                },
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
        Ok(desktop)
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn bounds(&self, id: &str) -> Result<SnapshotRect> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .map(|element| element.bounds)
                    .with_context(|| format!("find {id}"))
            })
        })?
    }

    fn text(&self, id: &str) -> Result<String> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .and_then(|element| element.text.clone())
                    .with_context(|| format!("find the text of {id}"))
            })
        })?
    }

    fn image(&self) -> Result<image::RgbaImage> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.render_to_image())
        })?
    }

    fn click(&self, id: &str) -> Result<()> {
        let at = self.bounds(id)?;
        self.window
            .simulate_click(point(px(at.x + at.width / 2.0), px(at.y + at.height / 2.0)));
        self.frame();
        Ok(())
    }
}
