//! Web `0.27.5` parity of the inspector tab order, the frame panel `Presentation` button and
//! frame thumbnails that paint canvas blocks and update after edits in the mounted editor.

use affine_desktop::{
    DesktopAppState, DesktopShellView, DocInspectorTab, palette_for, register_desktop_fonts,
};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::{
    client_id_from_seed,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    MouseMoveEvent, PlatformInput, Rgba, SnapshotRect, Window, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const BOARD: &str = "doc-board";
const MEDIA_CARD: &str = "desktop.inspector.frame.item.frame-media";
const AWAY: (f32, f32) = (1278.0, 798.0);

struct Shell {
    platform: std::rc::Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn new(theme: ThemeMode) -> Result<Self> {
        Self::with_board(theme, |store| {
            add_media_frame(store.docs.get_mut(BOARD).context("board")?)
        })
    }

    fn with_board(
        theme: ThemeMode,
        board: impl FnOnce(&mut affine_desktop::doc_store::DesktopDocStore) -> Result<()>,
    ) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        board(&mut state.store)?;
        state.open_doc_in_active_pane(BOARD);
        state.inspector_tab = Some(DocInspectorTab::Frame);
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
        let window = platform.windows().into_iter().next().context("window")?;
        window.request_frame();
        platform.run_until_parked();
        Ok(Self {
            platform,
            app,
            handle,
            window,
        })
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut ui::Context<DesktopShellView>) -> T,
    ) -> Result<T> {
        self.app.update(|cx| self.handle.update(cx, f))
    }

    fn bounds(&self, id: &str) -> Result<SnapshotRect> {
        self.update(|_, window, _| window.frame_snapshot().elements.get(id).map(|e| e.bounds))?
            .with_context(|| format!("find {id}"))
    }

    fn hover(&self, x: f32, y: f32) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                ..Default::default()
            }));
        self.frame();
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn image(&self) -> Result<image::RgbaImage> {
        self.update(|_, window, _| window.render_to_image())?
    }
}

/// Adds a frame that holds a bookmark card and a linked document card and nothing else.
fn add_media_frame(entry: &mut affine_desktop::doc_store::LiveDocEntry) -> Result<()> {
    let session = entry.try_session_mut().unwrap();
    let blocks = [
        (
            "frame-media",
            BlockSpec::Frame {
                title: "Media".into(),
                xywh: Some("[1000,0,400,300]".into()),
                presentation_index: Some("a2".into()),
            },
            None,
        ),
        (
            "bookmark-media",
            BlockSpec::Bookmark {
                url: "https://affine.pro/".into(),
                title: Some("AFFiNE".into()),
                description: Some("Docs, whiteboards and databases.".into()),
            },
            Some([1020.0, 20.0, 360.0, 114.0]),
        ),
        (
            "linked-media",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc-sync".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
            Some([1020.0, 160.0, 360.0, 114.0]),
        ),
    ];
    for (now, (id, spec, xywh)) in (200..).zip(blocks) {
        session.add_block(id, spec, Some("surface-board"), None, now)?;
        if let Some(xywh) = xywh {
            session.set_block_xywh(id, xywh, now)?;
        }
    }
    let snap = session.read_page_snapshot_arc()?;
    entry.set_snapshot(snap);
    Ok(())
}

/// Pixels of the thumbnail of `card` that differ from its top-left pixel.
fn thumbnail_ink(image: &image::RgbaImage, card: SnapshotRect) -> usize {
    let (left, top) = (card.x as u32 + 4, card.y as u32 + 32);
    let (right, bottom) = ((card.x + card.width) as u32 - 4, top + 164);
    let background = image.get_pixel(left, top).0;
    (top..bottom)
        .flat_map(|y| (left..right).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let pixel = image.get_pixel(x, y).0;
            pixel
                .iter()
                .zip(background)
                .any(|(a, b)| a.abs_diff(b) > 24)
        })
        .count()
}

#[test]
fn inspector_tabs_follow_the_web_order() -> Result<()> {
    let shell = Shell::new(ThemeMode::Light)?;
    let xs = ["info", "journal", "outline", "frame"].map(|id| {
        shell
            .bounds(&format!("desktop.inspector.tab.{id}"))
            .map(|b| b.x)
    });
    let xs = xs.into_iter().collect::<Result<Vec<_>>>()?;
    assert!(xs.windows(2).all(|pair| pair[0] < pair[1]), "{xs:?}");
    Ok(())
}

#[test]
fn presentation_button_rests_on_white_and_hovers_with_the_hover_color() -> Result<()> {
    for (theme, white) in [(ThemeMode::Light, [255; 3]), (ThemeMode::Dark, [0; 3])] {
        let shell = Shell::new(theme)?;
        let button = shell.bounds("desktop.inspector.frame.present")?;
        let (x, y) = (button.x + 4.0, button.y + button.height / 2.0);
        shell.hover(AWAY.0, AWAY.1);
        let rest = shell.image()?.get_pixel(x as u32, y as u32).0;
        assert_eq!(rest[..3], white, "{theme:?} rest");
        // The hover color replaces the white, so it composites over the panel.
        let panel = shell.image()?.get_pixel(x as u32 - 8, y as u32).0;
        shell.hover(x + 0.5, y + 0.5);
        let hovered = shell.image()?.get_pixel(x as u32, y as u32).0;
        let hover = Rgba::from(palette_for(theme).hover_color);
        for (i, channel) in [hover.r, hover.g, hover.b].into_iter().enumerate() {
            let expected = channel * 255.0 * hover.a + f32::from(panel[i]) * (1.0 - hover.a);
            assert!(
                (f32::from(hovered[i]) - expected).abs() <= 1.0,
                "{theme:?} hover channel {i}: {hovered:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn frame_thumbnails_paint_canvas_blocks_and_follow_linked_titles() -> Result<()> {
    let shell = Shell::new(ThemeMode::Light)?;
    let card = shell.bounds(MEDIA_CARD)?;
    let before = shell.image()?;
    let ink = thumbnail_ink(&before, card);
    assert!(ink > 500, "bookmark and linked document cards paint: {ink}");

    shell.update(|shell, _, cx| {
        assert!(
            shell
                .state
                .store
                .rename_doc("doc-sync", "Renamed sync spec", 1_764_400_000)
        );
        cx.notify();
    })?;
    shell.frame();
    let after = shell.image()?;
    assert!(
        changed_thumbnail_pixels(&before, &after, card) > 0,
        "the renamed title reaches the thumbnail"
    );
    Ok(())
}

fn changed_thumbnail_pixels(
    before: &image::RgbaImage,
    after: &image::RgbaImage,
    card: SnapshotRect,
) -> usize {
    let rows = card.y as u32 + 32..card.y as u32 + 196;
    rows.flat_map(|y| (card.x as u32..(card.x + card.width) as u32).map(move |x| (x, y)))
        .filter(|&(x, y)| before.get_pixel(x, y) != after.get_pixel(x, y))
        .count()
}

/// Adds 250 notes of two paragraphs each in a 25 × 10 grid and 20 frames over them through
/// the store update path.
fn grow_large_board(store: &mut affine_desktop::doc_store::DesktopDocStore) -> Result<()> {
    let entry = store.get_doc(BOARD).context("board")?;
    let base = entry.try_session().unwrap().encode_state_vector_v1()?;
    let mut s = PageDocSession::new(BOARD, client_id_from_seed(9))?;
    s.apply_remote_update_v1(&entry.try_session().unwrap().encode_update_v1()?)?;
    for i in 0..250 {
        let note = format!("note-{i}");
        let (x, y) = ((i % 25) * 320, 2000 + (i / 25) * 240);
        let xywh = Some(format!("[{x},{y},300,220]"));
        s.add_block(&note, BlockSpec::Note { xywh }, Some("root"), None, 300)?;
        for p in 0..2 {
            let text = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!("Note {i} paragraph {p}: spatial planning text for the board."),
            };
            s.add_block(format!("text-{i}-{p}"), text, Some(&note), None, 300)?;
        }
    }
    for f in 0..20 {
        let frame = BlockSpec::Frame {
            title: format!("Frame {f}"),
            xywh: Some(format!(
                "[{},{},1600,1200]",
                (f % 5) * 1600,
                2000 + (f / 5) * 600
            )),
            presentation_index: Some(format!("b{f:02}")),
        };
        s.add_block(
            format!("frame-{f}"),
            frame,
            Some("surface-board"),
            None,
            301,
        )?;
    }
    let diff = s.encode_diff_v1(&base)?;
    anyhow::ensure!(
        store.apply_remote_doc_update(BOARD, &diff),
        "grow the board"
    );
    Ok(())
}

#[test]
fn shell_frame_after_a_mounted_editor_edit_keeps_the_thumbnail_canvas() -> Result<()> {
    let shell = Shell::with_board(ThemeMode::Light, |store| {
        add_media_frame(store.docs.get_mut(BOARD).context("board")?)?;
        grow_large_board(store)
    })?;
    let doc_rev = || {
        shell.update(|shell, _, _| {
            shell
                .state
                .store
                .get_doc(BOARD)
                .map(|entry| entry.try_session().unwrap().revision())
                .context("board")
        })?
    };
    // The store builds its document lists once per metadata revision.
    let view_builds = || {
        shell.update(|shell, _, _| {
            let store = &shell.state.store;
            store.visible_docs();
            store.derived_work().view_builds
        })
    };
    let builds = view_builds()?;
    for edit in 1..=4 {
        let before = doc_rev()?;
        shell.update(|shell, _, cx| -> Result<()> {
            let pane = shell.state.split.active().id;
            let editor = shell.editor_host().pane_entity(pane).context("editor")?;
            editor.update(cx, |view, cx| {
                view.edit_document(cx, |doc| -> Result<()> {
                    let page = doc.workspace.page_mut(BOARD).context("board page")?;
                    let block = format!("text-{}-0", edit * 31);
                    page.insert_text(&block, "prop:text", 0, "Edited ", 400 + edit)?;
                    Ok(())
                })
            })
        })??;
        shell.frame();
        assert!(doc_rev()? > before, "edit {edit} reaches the store");
        assert_eq!(
            view_builds()?,
            builds,
            "edit {edit} keeps the document lists"
        );
    }
    let card = shell.bounds(MEDIA_CARD)?;
    let before = shell.image()?;
    shell.update(|shell, _, cx| {
        assert!(
            shell
                .state
                .store
                .rename_doc("doc-sync", "Renamed sync spec", 1_764_400_000)
        );
        cx.notify();
    })?;
    shell.frame();
    assert_eq!(
        view_builds()?,
        builds + 1,
        "the rename updates the document lists"
    );
    let after = shell.image()?;
    assert!(
        changed_thumbnail_pixels(&before, &after, card) > 0,
        "the renamed title reaches the thumbnail"
    );
    Ok(())
}
