//! Geometry and Web `0.27.5` colors and hover for document properties and Settings.

use affine_client::WorkspaceSession;
use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, DocInspectorTab, palette_for,
    register_desktop_fonts, sqlite_loader::SqliteLazyBacking,
};
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow, Hsla,
    MouseMoveEvent, PlatformInput, Rgba, SnapshotRect, Window, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const DOC: &str = "doc-sync";
const AWAY: (f32, f32) = (1278.0, 798.0);

/// Switch colors of Web `RadioGroup`: track, checked option, and the
/// `--affine-v2-switch-buttonBackground-hover` overlay of an unchecked option.
fn switch_colors(theme: ThemeMode) -> ([u8; 3], [u8; 3], Hsla) {
    match theme {
        ThemeMode::Light => (
            [243; 3],
            [255; 3],
            Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 13.0 / 255.0,
            }
            .into(),
        ),
        ThemeMode::Dark => (
            [37; 3],
            [65; 3],
            Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 13.0 / 255.0,
            }
            .into(),
        ),
    }
}

#[test]
fn page_width_radio_groups_fit_their_layout_and_match_web_colors_and_hover() -> Result<()> {
    // (option ids, option width, hit height, pill height, gap, opens settings, readonly)
    let cases = [
        (
            [
                "desktop.inspector.page_width.standard",
                "desktop.inspector.page_width.full",
            ],
            72.0,
            24.0,
            20,
            4.0,
            false,
            false,
        ),
        (
            [
                "desktop.inspector.page_width.standard",
                "desktop.inspector.page_width.full",
            ],
            72.0,
            24.0,
            20,
            4.0,
            false,
            true,
        ),
        (
            [
                "desktop.settings.page_width.standard",
                "desktop.settings.page_width.full",
            ],
            122.0,
            32.0,
            28,
            2.0,
            true,
            false,
        ),
    ];
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let (track, active, hover) = switch_colors(theme);
        for ([selected, other], width, hit, pill, gap, settings, readonly) in cases {
            // The settings picker sits below the first screen of the `Editor` page at `800px`.
            let height = if settings { 1100 } else { 800 };
            let shell =
                Shell::new_with_size(page_width_state(theme, settings, readonly), 1280, height)?;
            if settings {
                shell.click("desktop.settings.editor")?;
            }
            let label = format!("{theme:?} {selected} readonly={readonly}");
            let (a, b) = (shell.bounds(selected)?, shell.bounds(other)?);
            for option in [a, b] {
                assert_eq!((option.width, option.height), (width, hit), "{label}");
            }
            assert_eq!(b.x - (a.x + a.width), gap, "{label}: option gap");

            // Sample between the rounded corner and the label.
            let sample_inset = 8.0;
            let x = (a.x + sample_inset) as u32;
            if !readonly {
                assert_eq!(
                    shell.column_run(x, a, active)?,
                    pill,
                    "{label}: pill height"
                );
                check_rgb(shell.pixel(x, a.y as u32 + hit as u32 / 2)?, active, &label);
            }
            let (bx, by) = ((b.x + sample_inset) as u32, (b.y + hit / 2.0) as u32);
            let rest = shell.pixel(bx, by)?;
            if !readonly {
                check_rgb(rest, track, &label);
            }
            shell.hover(bx as f32 + 0.5, by as f32 + 0.5);
            let hovered = shell.pixel(bx, by)?;
            if readonly {
                assert_eq!(hovered, rest, "{label}: read-only option hover");
            } else {
                check_rgb(hovered, blend(hover, rest), &label);
            }

            shell.click(other)?;
            let full = shell.frame_state(|state| {
                if settings {
                    state.full_width_layout()
                } else {
                    state.effective_page_full_width(DOC)
                }
            })?;
            assert_eq!(full, !readonly, "{label}: click applies the width");
        }
    }
    Ok(())
}

/// The Web `PropertyRadioGroup` rows of each properties view: (row, value cell, options). The
/// first option is the checked one in the showcase document.
type RadioRows = [(&'static str, &'static str, &'static [&'static str]); 3];

const PANEL_RADIO_ROWS: RadioRows = [
    (
        "docPrimaryMode",
        "builtin.docPrimaryMode",
        &["custom.page", "custom.edgeless"],
    ),
    (
        "edgelessTheme",
        "builtin.edgelessTheme",
        &[
            "custom.edgelessTheme.system",
            "custom.edgelessTheme.light",
            "custom.edgelessTheme.dark",
        ],
    ),
    (
        "pageWidth",
        "builtin.pageWidth",
        &["page_width.standard", "page_width.full"],
    ),
];

const PAGE_HEADER_RADIO_ROWS: RadioRows = [
    (
        "docPrimaryMode",
        "prop.docPrimaryMode.value",
        &["prop.doc_mode.page", "prop.doc_mode.edgeless"],
    ),
    (
        "edgelessTheme",
        "prop.edgelessTheme.value",
        &[
            "prop.edgelessTheme.system",
            "prop.edgelessTheme.light",
            "prop.edgelessTheme.dark",
        ],
    ),
    (
        "pageWidth",
        "prop.pageWidth.value",
        &["prop.width.standard", "prop.width.full"],
    ),
];

#[test]
fn property_radio_groups_align_one_track_and_center_the_checked_pill_in_every_view() -> Result<()> {
    // (view prefix, rows, track width or `None` where the view is narrower than the track)
    let views = [
        ("desktop.inspector", PANEL_RADIO_ROWS, None),
        ("desktop.header.info", PANEL_RADIO_ROWS, Some(194.0)),
        ("desktop.page_header", PAGE_HEADER_RADIO_ROWS, Some(194.0)),
    ];
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let (track_rgb, active_rgb, _) = switch_colors(theme);
        for (view, rows, width) in views {
            let shell = Shell::new(state(theme, false))?;
            match view {
                "desktop.header.info" => {
                    shell.click("desktop.topbar.more")?;
                    shell.click("desktop.header.menu.doc_info")?;
                }
                "desktop.page_header" => {
                    shell.click("desktop.page_header.properties_toggle")?;
                    shell.click("desktop.page_header.properties.more")?;
                }
                _ => {}
            }
            let mut tracks = Vec::new();
            for (row, cell, options) in rows {
                let label = format!("{theme:?} {view} {row}");
                let cell = shell.bounds(&format!("{view}.{cell}"))?;
                let options = options
                    .iter()
                    .map(|id| shell.bounds(&format!("{view}.{id}")))
                    .collect::<Result<Vec<_>>>()?;
                let (first, last) = (options[0], options[options.len() - 1]);
                for option in &options {
                    assert_eq!((option.y, option.height), (first.y, 24.0), "{label}");
                }
                // The options fill the track height inside its 2 px inline inset.
                let (x, top, right) = (first.x - 2.0, first.y, last.x + last.width + 2.0);
                let bottom = top + first.height;
                assert!(right <= 1280.0 && bottom <= 800.0, "{label}: in the window");
                assert_eq!(top - cell.y, 3.0, "{label}: cell padding above the track");

                let (top, bottom) = (top as u32, bottom as u32);
                let rest = shell.column((last.x + 8.0) as u32, top - 1..bottom + 1)?;
                assert_ne!(rest[0], track_rgb, "{label}: above the track");
                assert_ne!(rest[rest.len() - 1], track_rgb, "{label}: below the track");
                for color in [rest[1], rest[rest.len() - 2]] {
                    check_rgb([color[0], color[1], color[2], 255], track_rgb, &label);
                }

                // Sample the checked option between its rounded corner and its label.
                let checked = shell.column((first.x + 8.0) as u32, top..bottom)?;
                let active = |color: &[u8; 3]| {
                    color
                        .iter()
                        .zip(active_rgb)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 1)
                };
                // The label can cross the column in the middle rows, so read only the pill edges.
                let pill_top = checked.iter().position(active).context("checked pill")?;
                let pill_bottom = checked.iter().rposition(active).context("checked pill")?;
                assert_eq!(
                    (pill_top, checked.len() - 1 - pill_bottom),
                    (2, 2),
                    "{label}: pill inset from the track top and bottom"
                );
                tracks.push((x, right - x));
            }
            let (x, track_width) = tracks[0];
            if let Some(width) = width {
                assert_eq!(track_width, width, "{theme:?} {view}: track width");
            }
            for (other_x, other_width) in &tracks {
                assert!((other_x - x).abs() <= 0.5, "{theme:?} {view}: {tracks:?}");
                assert_eq!(*other_width, track_width, "{theme:?} {view}: {tracks:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn reselecting_the_effective_page_width_preserves_inheritance() -> Result<()> {
    let shell = Shell::new(page_width_state(ThemeMode::Light, false, false))?;
    let explicit_width =
        |state: &DesktopAppState| state.store.get_doc(DOC).unwrap().meta.page_width;
    assert_eq!(shell.frame_state(explicit_width)?, None);
    shell.click("desktop.inspector.page_width.standard")?;
    assert_eq!(shell.frame_state(explicit_width)?, None);
    shell.click("desktop.inspector.page_width.full")?;
    assert_eq!(
        shell.frame_state(explicit_width)?,
        Some(affine_desktop::doc_store::PageWidth::Full)
    );
    Ok(())
}

#[test]
fn settings_close_and_inspector_link_rows_hover_with_the_layer_overlay() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let overlay = palette_for(theme).hover_overlay;
        let shell = Shell::new(state(theme, true))?;
        let close = shell.bounds("desktop.settings.close")?;
        shell.check_hover(close, 4.0, overlay)?;

        let shell = Shell::new(state(theme, false))?;
        let row = shell.bounds("desktop.inspector.backlink.doc-arch")?;
        shell.check_hover(row, row.width * 0.85, overlay)?;
    }
    Ok(())
}

#[test]
fn custom_property_menus_stay_within_narrow_viewports() -> Result<()> {
    // (viewport_width, expected_menu_width, expect_flush_left)
    let cases = [(1280, 220.0, false), (220, 220.0, true), (200, 200.0, true)];
    for (viewport_width, expected_width, expect_flush_left) in cases {
        let mut app_state = state(ThemeMode::Light, false);
        let prop_id = app_state
            .store
            .create_custom_property(DOC, "Status", "text")
            .context("create custom property")?;
        assert!(
            app_state
                .store
                .set_custom_property_value(DOC, &prop_id, "Ready")
        );
        // The Info tab shows the rows that `0.27.5` hides by default, so the window is taller.
        let shell = Shell::new_with_size(app_state, viewport_width, 1200)?;
        let vp = viewport_width as f32;

        shell.click("desktop.inspector.custom.add")?;
        let add_menu = shell.bounds("desktop.inspector.custom.menu.create")?;
        let add_item = shell.bounds("desktop.inspector.custom.create.text")?;
        assert_eq!(add_menu.width, expected_width, "vp={viewport_width}");
        assert!(
            add_menu.x >= 0.0 && add_menu.x + add_menu.width <= vp,
            "vp={viewport_width} add_menu={add_menu:?}"
        );
        assert!(
            add_item.x >= 0.0 && add_item.x + add_item.width <= vp,
            "vp={viewport_width} add_item={add_item:?}"
        );
        if expect_flush_left {
            assert_eq!(add_menu.x, 0.0, "vp={viewport_width} add_menu.x");
        }

        shell.click(&format!("desktop.inspector.custom.{prop_id}.name"))?;
        let edit_menu = shell.bounds("desktop.inspector.custom.menu.edit")?;
        let hide_empty_id = "desktop.inspector.custom.visibility.hide-when-empty";
        let hide_empty = shell.bounds(hide_empty_id)?;
        assert_eq!(edit_menu.width, expected_width, "vp={viewport_width}");
        assert!(
            edit_menu.x >= 0.0 && edit_menu.x + edit_menu.width <= vp,
            "vp={viewport_width} edit_menu={edit_menu:?}"
        );
        assert!(
            hide_empty.x >= 0.0 && hide_empty.x + hide_empty.width <= vp,
            "vp={viewport_width} hide_empty={hide_empty:?}"
        );
        if expect_flush_left {
            assert_eq!(edit_menu.x, 0.0, "vp={viewport_width} edit_menu.x");
        }

        shell.click(hide_empty_id)?;
        let show = shell.frame_state(|state| {
            WorkspaceSession::custom_property_rows(state.store.directory.db(), DOC)
                .into_iter()
                .find(|(info, _)| info.id == prop_id)
                .and_then(|(info, _)| info.show)
        })?;
        assert_eq!(
            show.as_deref(),
            Some("hide-when-empty"),
            "vp={viewport_width}: clicking visibility option updates property"
        );
    }
    Ok(())
}

fn state(theme: ThemeMode, settings: bool) -> DesktopAppState {
    let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
    state.navigate_active_pane(DesktopRoute::Doc(DOC.into()));
    state.inspector_tab = Some(DocInspectorTab::Info);
    if settings {
        state.open_settings();
    }
    state
}

fn page_width_state(theme: ThemeMode, settings: bool, readonly: bool) -> DesktopAppState {
    let mut state = state(theme, settings);
    assert!(state.store.edit_workspace_custom_property(
        "pageWidth",
        None,
        Some("always-show"),
        false,
    ));
    if readonly {
        state.store.sqlite_backing = Some(SqliteLazyBacking::new(
            "readonly-preview.affine",
            "preview",
            0,
        ));
    }
    state
}

fn blend(color: Hsla, under: [u8; 4]) -> [u8; 3] {
    let color = Rgba::from(color);
    let mut out = [0; 3];
    for (i, source) in [color.r, color.g, color.b].into_iter().enumerate() {
        let mixed = source * 255.0 * color.a + f32::from(under[i]) * (1.0 - color.a);
        out[i] = mixed.round() as u8;
    }
    out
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
        Self::new_with_size(state, 1280, 800)
    }

    fn new_with_size(state: DesktopAppState, width: u32, height: u32) -> Result<Self> {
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

    fn frame_state<T>(&self, read: impl FnOnce(&DesktopAppState) -> T) -> Result<T> {
        self.app
            .update(|cx| self.handle.update(cx, |view, _, _| read(&view.state)))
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

    fn click(&self, id: &str) -> Result<()> {
        let b = self.bounds(id)?;
        self.window
            .simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
        self.window.request_frame();
        Ok(())
    }

    fn hover(&self, x: f32, y: f32) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                ..Default::default()
            }));
        self.window.request_frame();
    }

    fn pixel(&self, x: u32, y: u32) -> Result<[u8; 4]> {
        self.frame(|window| Ok(window.render_to_image()?.get_pixel(x, y).0))
    }

    /// Counts the rows of column `x` inside `bounds` that have color `rgb`.
    fn column_run(&self, x: u32, bounds: SnapshotRect, rgb: [u8; 3]) -> Result<u32> {
        self.frame(|window| {
            let image = window.render_to_image()?;
            let rows = bounds.y as u32..(bounds.y + bounds.height) as u32;
            Ok(rows
                .filter(|&y| image.get_pixel(x, y).0[..3] == rgb)
                .count() as u32)
        })
    }

    /// Reads the colors of column `x` over `rows`.
    fn column(&self, x: u32, rows: std::ops::Range<u32>) -> Result<Vec<[u8; 3]>> {
        self.frame(|window| {
            let image = window.render_to_image()?;
            Ok(rows
                .map(|y| {
                    let [r, g, b, _] = image.get_pixel(x, y).0;
                    [r, g, b]
                })
                .collect())
        })
    }

    fn check_hover(&self, bounds: SnapshotRect, dx: f32, color: Hsla) -> Result<()> {
        let (x, y) = (bounds.x + dx, bounds.y + bounds.height / 2.0);
        self.hover(AWAY.0, AWAY.1);
        let before = self.pixel(x as u32, y as u32)?;
        self.hover(x + 0.5, y + 0.5);
        let after = self.pixel(x as u32, y as u32)?;
        assert_ne!(after, before, "hover must change the background");
        check_rgb(after, blend(color, before), "hover overlay");
        Ok(())
    }
}
