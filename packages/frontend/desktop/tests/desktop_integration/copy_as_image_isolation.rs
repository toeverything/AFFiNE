//! Regression tests verifying `Copy as image` captures an isolated Edgeless canvas without
//! leaking `DesktopShellView` floating sidebars or shell chrome into the exported PNG.

use affine_desktop::{DesktopAppState, DesktopShellView, DocViewMode, register_desktop_fonts};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::schema::SurfaceElementSpec;
use playground::edgeless::{EdgelessElementAction, EdgelessElementToolbarHost};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, ClipboardEntry,
    HeadlessPlatform, HeadlessWindow, ImageFormat, Keystroke, Modifiers, MouseMoveEvent,
    PlatformInput, SnapshotRect, Window, WindowBounds, WindowHandle, WindowOptions, point, px,
    size,
};
use ui_tokens::ThemeMode;
use y_octo::{Any, SessionValue};

const BOARD_DOC: &str = "doc-board";

struct ShellHarness {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl ShellHarness {
    fn new(width: u32, height: u32) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let entry = state.store.docs.get_mut(BOARD_DOC).context("board doc")?;
        entry
            .try_session_mut()
            .unwrap()
            .structural_edit(500, |page| {
                page.add_surface_element(
                    "surface-board",
                    "probe-rect",
                    "z9",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[100,100,760,500]".into(),
                        seed: 42,
                        filled: true,
                        text: Some("probe".into()),
                    },
                    500,
                )?;
                page.set_surface_element_field(
                    "surface-board",
                    "probe-rect",
                    "fillColor",
                    SessionValue::Any(Any::String("#f5cf47".into())),
                    500,
                )?;
                page.set_surface_element_field(
                    "surface-board",
                    "probe-rect",
                    "strokeColor",
                    SessionValue::Any(Any::String("#f5cf47".into())),
                    500,
                )?;
                Ok(())
            })?;
        {
            let snap = entry.try_session().unwrap().read_page_snapshot_arc()?;
            entry.set_snapshot(snap);
        }
        state.open_doc_in_active_pane(BOARD_DOC);
        state.split.active_mut().set_mode(DocViewMode::Edgeless);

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
        let window = platform.windows().into_iter().next().context("window")?;
        window.request_frame();
        platform.run_until_parked();
        Ok(Self {
            app,
            handle,
            window,
        })
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut ui::Context<DesktopShellView>) -> T,
    ) -> Result<T> {
        self.app.update(|cx| self.handle.update(cx, f))
    }

    fn key(&self, key: &'static str) -> Result<()> {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse(key).expect("valid keystroke"), cx);
            })
        })?;
        self.window.request_frame();
        Ok(())
    }

    fn move_mouse(&self, x: f32, y: f32) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
        self.window.request_frame();
    }

    fn read_clipboard_png(&self) -> Result<(Vec<u8>, image::RgbaImage)> {
        let item = self
            .app
            .update(|cx| cx.read_from_clipboard())
            .context("clipboard should hold an image")?;
        let ClipboardEntry::Image(img) = &item.entries[0] else {
            anyhow::bail!("expected image clipboard entry, got {:?}", item.entries);
        };
        anyhow::ensure!(img.format == ImageFormat::Png, "expected PNG format");
        let decoded =
            image::load_from_memory_with_format(&img.bytes, image::ImageFormat::Png)?.to_rgba8();
        Ok((img.bytes.clone(), decoded))
    }
}

#[test]
fn floating_sidebar_does_not_pollute_copy_as_image_export() -> Result<()> {
    let shell = ShellHarness::new(980, 700)?;
    let is_mac = shell.shell(|_, _, cx| cx.platform_info().is_mac())?;
    shell.key(if is_mac { "cmd-/" } else { "ctrl-/" })?;

    let pane_id = shell.shell(|view, _, _| view.state.split.active().id)?;
    shell.shell(|view, window, cx| {
        let editor = view
            .editor_host()
            .pane_entity(pane_id)
            .expect("mounted pane editor");
        editor.update(cx, |pg, cx| {
            pg.set_edgeless_camera(0.0, 0.0, 1.0, cx);
            pg.edgeless_set_selection(["probe-rect".into()], cx);
        });
        let _ = window;
    })?;
    shell.window.request_frame();

    let export_once = || -> Result<(Vec<u8>, image::RgbaImage)> {
        shell.shell(|view, window, cx| {
            let editor = view
                .editor_host()
                .pane_entity(pane_id)
                .expect("mounted pane editor");
            editor.update(cx, |pg, cx| {
                pg.edgeless_element_action(EdgelessElementAction::CopyAsImage, window, cx);
            });
        })?;
        shell.window.request_frame();
        shell.read_clipboard_png()
    };

    // 1. Export with floating sidebar closed.
    let closed_bounds = shell.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get("desktop.sidebar.floating")
            .map(|e| e.bounds)
    })?;
    assert_eq!(closed_bounds, None);
    let (bytes_closed, img_closed) = export_once()?;

    // 2. Open floating sidebar `(4, 92, 248, 600)` over the left edge of the selected canvas item.
    shell.move_mouse(2.0, 96.0);
    let float_bounds = shell.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get("desktop.sidebar.floating")
            .map(|e| e.bounds)
    })?;
    assert_eq!(
        float_bounds,
        Some(SnapshotRect {
            x: 4.0,
            y: 92.0,
            width: 248.0,
            height: 600.0,
        })
    );

    let (bytes_open, img_open) = export_once()?;

    if let Ok(dir) = std::env::var("COPY_AS_IMAGE_EVIDENCE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir)?;
        img_closed.save(dir.join("after-float-false.png"))?;
        img_open.save(dir.join("after-float-true.png"))?;
    }

    assert_eq!(img_closed.dimensions(), (800, 540));
    assert_eq!(img_open.dimensions(), (800, 540));
    let diff_pixels = img_closed
        .pixels()
        .zip(img_open.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(
        diff_pixels, 0,
        "floating sidebar leaked into exported PNG ({diff_pixels} differing pixels)"
    );
    assert_eq!(
        bytes_closed, bytes_open,
        "exported PNG bytes must be byte-identical whether floating sidebar is open or closed"
    );

    // Floating sidebar, camera, and selection remain intact after capture.
    shell.shell(|view, window, cx| {
        assert_eq!(
            window
                .frame_snapshot()
                .elements
                .get("desktop.sidebar.floating")
                .map(|e| e.bounds),
            Some(SnapshotRect {
                x: 4.0,
                y: 92.0,
                width: 248.0,
                height: 600.0,
            })
        );
        let editor = view
            .editor_host()
            .pane_entity(pane_id)
            .expect("mounted pane editor");
        let pg = editor.read(cx);
        assert_eq!(pg.edgeless_camera().zoom, 1.0);
        assert!(pg.edgeless_selection().contains("probe-rect"));
    })?;
    Ok(())
}
