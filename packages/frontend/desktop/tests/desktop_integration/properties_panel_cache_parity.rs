//! Web `0.27.5` name column of built-in and custom property rows in the inspector, and
//! inspector rows that follow property, trash, and link edits.

use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
};

use affine_client::WorkspaceSession;
use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, DocInspectorTab, doc_store::SessionWriter,
    palette_for, register_desktop_fonts,
};
use affine_store::{directory::DocMode, workspace_db::WorkspaceDbTableName};
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow, Hsla,
    Rgba, SnapshotRect, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::{DARK_THEME, LIGHT_THEME, ThemeMode};

const DOC: &str = "doc-sync";
/// Name column width in the default inspector and the Web row gap.
const NAME_WIDTH: f32 = 123.0;
const ROW_GAP: f32 = 4.0;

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

    fn edit<T>(&self, edit: impl FnOnce(&mut DesktopAppState) -> T) -> Result<T> {
        let out = self.app.update(|cx| {
            self.handle.update(cx, |view, _, cx| {
                let out = edit(view.state_mut());
                cx.notify();
                out
            })
        })?;
        self.window.request_frame();
        Ok(out)
    }

    fn bounds(&self, id: &str) -> Result<Option<SnapshotRect>> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .map(|element| element.bounds)
            })
        })
    }

    fn next_frame_callbacks(&self) -> Result<u64> {
        self.app.update(|cx| {
            cx.debug_state()["windows"][0]["frame"]["next_frame_callbacks"]
                .as_u64()
                .context("window next-frame callback count")
        })
    }

    fn click(&self, id: &str) -> Result<()> {
        let bounds = self
            .bounds(id)?
            .with_context(|| format!("missing element {id}"))?;
        self.window.simulate_click(point(
            px(bounds.x + bounds.width * 0.5),
            px(bounds.y + bounds.height * 0.5),
        ));
        self.window.request_frame();
        Ok(())
    }

    fn icon_sprites(&self) -> Result<Vec<(SnapshotRect, Hsla)>> {
        self.collect_icon_sprites(0, 16.0)
    }

    fn menu_order(&self, menu: SnapshotRect) -> Result<u32> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .rendered_scene()
                    .quads
                    .iter()
                    .filter(|quad| {
                        (quad.bounds.origin.x.0 - menu.x).abs() <= 1.0
                            && (quad.bounds.origin.y.0 - menu.y).abs() <= 1.0
                            && (quad.bounds.size.width.0 - menu.width).abs() <= 1.0
                            && (quad.bounds.size.height.0 - menu.height).abs() <= 1.0
                    })
                    .map(|quad| quad.order)
                    .min()
                    .context("menu quad")
            })
        })?
    }

    fn label_colors(&self, min_order: u32, label: SnapshotRect) -> Result<Vec<Hsla>> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                let scene = window.rendered_scene();
                scene
                    .monochrome_sprites
                    .iter()
                    .map(|sprite| (sprite.order, sprite.bounds.center(), sprite.color))
                    .chain(
                        scene
                            .subpixel_sprites
                            .iter()
                            .map(|sprite| (sprite.order, sprite.bounds.center(), sprite.color)),
                    )
                    .filter(|(order, point, _)| {
                        *order > min_order
                            && point.x.0 >= label.x
                            && point.x.0 <= label.right()
                            && point.y.0 >= label.y
                            && point.y.0 <= label.bottom()
                    })
                    .map(|(_, _, color)| color)
                    .collect()
            })
        })
    }

    fn collect_icon_sprites(&self, min_order: u32, size: f32) -> Result<Vec<(SnapshotRect, Hsla)>> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .rendered_scene()
                    .monochrome_sprites
                    .iter()
                    .filter(|sprite| {
                        let w = sprite.bounds.size.width.0;
                        let h = sprite.bounds.size.height.0;
                        sprite.order >= min_order
                            && (w - size).abs() <= 0.1
                            && (h - size).abs() <= 0.1
                    })
                    .map(|sprite| {
                        (
                            SnapshotRect::new(
                                sprite.bounds.origin.x.0,
                                sprite.bounds.origin.y.0,
                                sprite.bounds.size.width.0,
                                sprite.bounds.size.height.0,
                            ),
                            sprite.color,
                        )
                    })
                    .collect()
            })
        })
    }

    fn render_image(&self) -> Result<Vec<u8>> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                let img = window.render_to_image()?;
                Ok::<_, anyhow::Error>(img.into_raw())
            })
        })?
    }
}

fn state(theme: ThemeMode) -> (DesktopAppState, [String; 2]) {
    let mut state = DesktopAppState::seed_showcase(theme, "2026-12-04");
    let ids =
        [("Estimate", "number", "3"), ("Status", "text", "Ready")].map(|(name, kind, value)| {
            let id = state
                .store
                .create_custom_property(DOC, name, kind)
                .expect("new property");
            assert!(state.store.set_custom_property_value(DOC, &id, value));
            id
        });
    state.navigate_active_pane(DesktopRoute::Doc(DOC.into()));
    state.inspector_tab = Some(DocInspectorTab::Info);
    (state, ids)
}

#[test]
fn builtin_and_custom_property_rows_share_the_web_name_column() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let (state, ids) = state(theme);
        let shell = Shell::new(state)?;
        let row = shell
            .bounds("desktop.inspector.builtin.updatedAt")?
            .context("updated row")?;
        for id in &ids {
            let label = format!("{theme:?} {id}");
            let name = shell
                .bounds(&format!("desktop.inspector.custom.{id}.name"))?
                .context("custom name")?;
            let value = shell
                .bounds(&format!("desktop.inspector.custom.{id}.value"))?
                .context("custom value")?;
            assert_eq!((name.x, name.width), (row.x, NAME_WIDTH), "{label}: name");
            assert_eq!(value.x, row.x + NAME_WIDTH + ROW_GAP, "{label}: value");
            assert!(value.x + value.width <= row.x + row.width, "{label}: width");
        }
    }
    Ok(())
}

#[test]
fn inspector_rows_follow_property_trash_and_link_edits() -> Result<()> {
    let (state, _) = state(ThemeMode::Light);
    let shell = Shell::new(state)?;
    let shown = |id: &str| shell.bounds(id).map(|bounds| bounds.is_some());
    let backlink = "desktop.inspector.backlink.doc-arch";
    assert!(shown(backlink)?, "seeded backlink");

    let added = shell.edit(|state| {
        state
            .store
            .create_custom_property(DOC, "Owner", "text")
            .expect("new property")
    })?;
    assert!(shown(&format!("desktop.inspector.custom.{added}.name"))?);

    assert!(shell.edit(|state| state.store.trash_doc("doc-arch", 1_764_301_000))?);
    assert!(!shown(backlink)?, "trashed backlink");
    assert!(shell.edit(|state| state.store.restore_doc("doc-arch", 1_764_301_001))?);
    assert!(shown(backlink)?, "restored backlink");

    let source = shell.edit(|state| {
        let id = state.store.create_doc(
            "Linked note",
            affine_store::directory::DocMode::Page,
            None,
            1_764_301_002,
        );
        let entry = state.store.docs.get_mut(&id).expect("new doc");
        entry.meta.outgoing_refs.push(DOC.into());
        state.store.trash_doc(&id, 1_764_301_003);
        state.store.restore_doc(&id, 1_764_301_004);
        id
    })?;
    assert!(
        shown(&format!("desktop.inspector.backlink.{source}"))?,
        "new link"
    );
    Ok(())
}

#[test]
fn inspector_retries_a_contended_property_read_and_stops_after_refresh() -> Result<()> {
    const NOW: i64 = 1_764_301_000;
    let (mut state, sessions) =
        DesktopAppState::open_local(&Default::default(), ThemeMode::Light, "2026-12-04", NOW)?;
    let workspace = state.store.active_workspace().id.clone();
    let (_, session) = sessions
        .into_iter()
        .find(|(id, _)| id == &workspace)
        .context("active session")?;
    let directory = session.directory().shared_directory();
    state.store.bind_writer(SessionWriter::new(
        workspace,
        Arc::new(Mutex::new(session)),
        Default::default(),
        NOW,
    ));
    let doc = state
        .store
        .create_doc("Property retry test", DocMode::Page, None, NOW);
    let id = state
        .store
        .create_custom_property(&doc, "Status", "text")
        .context("new property")?;
    assert!(state.store.set_custom_property_value(&doc, &id, "Ready"));
    state.navigate_active_pane(DesktopRoute::Doc(doc));
    state.inspector_tab = Some(DocInspectorTab::Info);
    let shell = Shell::new(state)?;
    let row = format!("desktop.inspector.custom.{id}.name");
    assert!(shell.bounds(&row)?.is_some(), "initial property row");
    assert_eq!(shell.next_frame_callbacks()?, 0, "initial frame settled");

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let writer = thread::spawn(move || {
        let mut guard = directory.lock().expect("session directory");
        WorkspaceSession::edit_custom_property_in(guard.db_mut(), &id, None, None, true)
            .expect("edit property")
            .expect("deleted property");
        locked_tx.send(()).expect("lock signal");
        release_rx.recv().expect("release signal");
    });

    locked_rx.recv()?;
    shell.edit(|_| ())?;
    let held_row = shell.bounds(&row)?;
    let held_callbacks = shell.next_frame_callbacks()?;
    release_tx.send(())?;
    writer.join().expect("property writer");

    // The display drives the retry after the only shell notification.
    shell.window.request_frame();
    assert!(held_row.is_some(), "contended frame keeps the old row");
    // The contended database backlinks read also schedules one callback.
    assert_eq!(held_callbacks, 2, "both contended reads schedule a retry");
    assert!(
        shell.bounds(&row)?.is_none(),
        "retry removes the deleted row"
    );
    assert_eq!(shell.next_frame_callbacks()?, 0, "refreshed frame settled");
    Ok(())
}

fn expected_icon_secondary(theme: ThemeMode) -> Hsla {
    let tokens = match theme {
        ThemeMode::Light => &LIGHT_THEME,
        ThemeMode::Dark => &DARK_THEME,
    };
    let color = tokens
        .color("--affine-v2-icon-secondary")
        .unwrap_or(tokens.text_secondary);
    Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: f32::from(color.a) / 255.0,
    }
    .into()
}

fn assert_hsla_close(actual: Hsla, expected: Hsla, label: &str) {
    let a = Rgba::from(actual);
    let e = Rgba::from(expected);
    for (ch, (av, ev)) in [
        ("r", (a.r, e.r)),
        ("g", (a.g, e.g)),
        ("b", (a.b, e.b)),
        ("a", (a.a, e.a)),
    ] {
        assert!(
            (av - ev).abs() <= 0.01,
            "{label} channel {ch}: got {av}, expected {ev}"
        );
    }
}

fn sprites_in(
    sprites: &[(SnapshotRect, Hsla)],
    container: SnapshotRect,
) -> Vec<(SnapshotRect, Hsla)> {
    let mut found: Vec<_> = sprites
        .iter()
        .copied()
        .filter(|(rect, _)| {
            let cx = rect.x + rect.width * 0.5;
            let cy = rect.y + rect.height * 0.5;
            cx >= container.x
                && cx <= container.right()
                && cy >= container.y
                && cy <= container.bottom()
        })
        .collect();
    found.sort_by(|(a, _), (b, _)| a.x.total_cmp(&b.x));
    found
}

fn icon_patch(raw: &[u8], rect: SnapshotRect) -> Vec<[u8; 4]> {
    let x0 = rect.x.round() as u32;
    let y0 = rect.y.round() as u32;
    let mut pixels = Vec::with_capacity(16 * 16);
    for dy in 0..16 {
        for dx in 0..16 {
            let idx = (((y0 + dy) * 1280 + (x0 + dx)) * 4) as usize;
            pixels.push([raw[idx], raw[idx + 1], raw[idx + 2], raw[idx + 3]]);
        }
    }
    pixels
}

#[test]
fn builtin_rows_render_web_icons_aligned_with_custom_rows() -> Result<()> {
    let builtins = [
        "tags",
        "docPrimaryMode",
        "journal",
        "createdAt",
        "updatedAt",
        "pageWidth",
    ];
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let (mut state, ids) = state(theme);
        assert!(state.store.edit_workspace_custom_property(
            "pageWidth",
            None,
            Some("always-show"),
            false,
        ));
        for (id, kind, index) in [
            ("docPrimaryMode", "docPrimaryMode", "a0000002"),
            ("journal", "journal", "a0000003"),
        ] {
            let row = serde_json::json!({
                "id": id,
                "type": kind,
                "index": index,
                "show": "always-show"
            });
            state
                .store
                .directory
                .db_mut()
                .upsert_db_row(WorkspaceDbTableName::DocCustomPropertyInfo, &row)
                .expect("seed builtin definition");
        }
        let due_id = state
            .store
            .create_custom_property(DOC, "Due", "date")
            .expect("date property");
        assert!(
            state
                .store
                .set_custom_property_value(DOC, &due_id, "2026-12-08")
        );

        let shell = Shell::new(state)?;
        let sprites = shell.icon_sprites()?;
        let image = shell.render_image()?;
        let expected_color = expected_icon_secondary(theme);

        let custom_name = shell
            .bounds(&format!("desktop.inspector.custom.{}.name", ids[0]))?
            .context("custom name")?;
        let custom_icon = sprites_in(&sprites, custom_name)
            .into_iter()
            .next()
            .context("custom row icon")?;
        assert_hsla_close(custom_icon.1, expected_color, "custom row icon color");

        let due_name = shell
            .bounds(&format!("desktop.inspector.custom.{due_id}.name"))?
            .context("due name")?;
        let due_icon = sprites_in(&sprites, due_name)
            .into_iter()
            .next()
            .context("due row icon")?;
        let due_patch = icon_patch(&image, due_icon.0);

        let mut patches = Vec::new();
        for id in builtins {
            let row = shell
                .bounds(&format!("desktop.inspector.builtin.{id}"))?
                .with_context(|| format!("missing builtin row {id}"))?;
            let name_cell = SnapshotRect::new(row.x, row.y, NAME_WIDTH, 30.0);
            let row_icons = sprites_in(&sprites, name_cell);
            assert_eq!(row_icons.len(), 1, "{theme:?} {id}: expected 1 icon");
            let (rect, color) = row_icons[0];
            assert!(
                (rect.x - custom_icon.0.x).abs() <= 0.1,
                "{theme:?} {id}: icon x {} != custom {}",
                rect.x,
                custom_icon.0.x
            );
            let dy = rect.y - row.y;
            let custom_dy = custom_icon.0.y - custom_name.y;
            assert!(
                (dy - custom_dy).abs() <= 0.5,
                "{theme:?} {id}: icon dy {dy} != custom {custom_dy}"
            );
            assert_hsla_close(color, expected_color, &format!("{theme:?} {id}"));
            let patch = icon_patch(&image, rect);
            assert!(
                patch.iter().any(|px| *px != patch[0]),
                "{theme:?} {id}: icon patch is flat"
            );
            if id == "updatedAt" {
                assert_eq!(
                    patch, due_patch,
                    "{theme:?}: updatedAt and date share DateTimeIcon"
                );
            }
            patches.push((id, patch));
        }

        for i in 0..patches.len() {
            for j in (i + 1)..patches.len() {
                assert_ne!(
                    patches[i].1, patches[j].1,
                    "{theme:?}: {} and {} should render distinct icons",
                    patches[i].0, patches[j].0
                );
            }
        }
    }
    Ok(())
}

#[test]
fn visibility_menu_matches_web_geometry_and_colors_for_each_selection() -> Result<()> {
    let modes = ["always-show", "hide-when-empty", "always-hide"];
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let (state, ids) = state(theme);
        let shell = Shell::new(state)?;
        let trigger = format!("desktop.inspector.custom.{}.name", ids[0]);
        let palette = palette_for(theme);
        let icon_primary = ui::rgb(match theme {
            ThemeMode::Light => 0x7a7a7a,
            ThemeMode::Dark => 0xf3f3f3,
        })
        .into();

        shell.click(&trigger)?;
        for selected_mode in ["always-show", "hide-when-empty"] {
            let menu = shell
                .bounds("desktop.inspector.custom.menu.edit")?
                .with_context(|| format!("{theme:?}: edit menu in {selected_mode}"))?;
            let menu_order = shell.menu_order(menu)?;
            let sprites = shell.collect_icon_sprites(menu_order, 20.0)?;
            let mut prefixes = Vec::new();
            for mode in modes {
                let id = format!("desktop.inspector.custom.visibility.{mode}");
                let bounds = shell.bounds(&id)?.with_context(|| id.clone())?;
                let label = shell
                    .bounds(&format!("{id}.label"))?
                    .context("menu label")?;
                let icons = sprites_in(&sprites, bounds);
                let selected = mode == selected_mode;
                assert_eq!(icons.len(), 1 + usize::from(selected), "{theme:?} {mode}");
                let (prefix, color) = icons[0];
                assert!((prefix.x - bounds.x - 4.0).abs() <= 0.1, "{theme:?} {mode}");
                assert!(
                    (label.x - prefix.right() - 8.0).abs() <= 0.1,
                    "{theme:?} {mode}"
                );
                assert_hsla_close(
                    color,
                    if selected {
                        palette.accent
                    } else {
                        icon_primary
                    },
                    mode,
                );
                if selected {
                    assert_hsla_close(icons[1].1, palette.accent, "selected done");
                }
                let colors = shell.label_colors(menu_order, label)?;
                assert!(!colors.is_empty(), "{theme:?} {mode}: missing label glyphs");
                for color in colors {
                    assert_hsla_close(
                        color,
                        if selected {
                            palette.accent
                        } else {
                            palette.text_primary
                        },
                        mode,
                    );
                }
                prefixes.push(prefix);
            }

            if selected_mode == "always-show" {
                shell.click("desktop.inspector.custom.visibility.hide-when-empty")?;
            } else {
                let image = shell.render_image()?;
                let view = icon_patch(&image, prefixes[0]);
                let invisible = icon_patch(&image, prefixes[2]);
                assert_ne!(
                    view, invisible,
                    "{theme:?}: ViewIcon and InvisibleIcon must have different shapes"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn inspector_mode_journal_and_template_write_through_the_property_controls() -> Result<()> {
    for (theme, name, language, date_label) in [
        (ThemeMode::Light, "light", "en", "Dec 4, 2026"),
        (ThemeMode::Dark, "dark", "fr", "4 déc. 2026"),
    ] {
        let (mut state, _) = state(theme);
        state.display_language = language.into();
        for id in ["docPrimaryMode", "journal", "template"] {
            assert!(state.store.edit_workspace_custom_property(
                id,
                None,
                Some("always-show"),
                false
            ));
        }
        let shell = Shell::new(state)?;
        shell.click("desktop.inspector.custom.edgeless")?;
        shell.click("desktop.inspector.custom.template")?;
        shell.click("desktop.inspector.custom.journal")?;
        shell.click("desktop.inspector.custom.journal.date")?;
        shell.click("desktop.inspector.custom.date.4")?;
        shell.edit(|state| {
            let meta = state.store.get_doc(DOC).expect("document");
            assert_eq!(
                meta.meta.default_mode,
                affine_store::directory::DocMode::Edgeless
            );
            assert_eq!(meta.meta.journal_date.as_deref(), Some("2026-12-04"));
            assert!(state.store.doc_is_template(DOC));
        })?;
        shell.app.update(|cx| {
            shell.handle.update(cx, |_, window, _| {
                let frame = window.frame_snapshot();
                let trigger = &frame.elements["desktop.inspector.custom.journal.date"];
                assert_eq!(trigger.text.as_deref(), Some(date_label));
            })
        })?;
        let icons = shell.collect_icon_sprites(0, 22.0)?;
        for control in ["journal", "template"] {
            let bounds = shell
                .bounds(&format!("desktop.inspector.custom.{control}"))?
                .context("checkbox control")?;
            let (_, color) = icons
                .iter()
                .find(|(icon, _)| bounds.contains_point(icon.x + 11.0, icon.y + 11.0))
                .context("22 px selected checkbox")?;
            assert_hsla_close(*color, palette_for(theme).accent, control);
        }
        if let Some(dir) = std::env::var_os("AFFINE_SHELL_EVIDENCE") {
            let bytes = shell.render_image()?;
            let image = image::RgbaImage::from_raw(1280, 800, bytes).context("inspector image")?;
            image.save(std::path::Path::new(&dir).join(format!("properties-{name}.png")))?;
        }
        shell.click("desktop.inspector.custom.journal")?;
        assert!(
            shell
                .bounds("desktop.inspector.custom.journal.date")?
                .is_none()
        );
        shell.edit(|state| {
            assert!(
                state
                    .store
                    .get_doc(DOC)
                    .expect("document")
                    .meta
                    .journal_date
                    .is_none()
            );
        })?;
    }
    Ok(())
}
