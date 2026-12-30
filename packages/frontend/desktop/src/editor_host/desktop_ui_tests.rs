#![cfg(not(target_family = "wasm"))]

use playground::EditorFontStyle::{self, Mono, Sans, Serif};
use ui::{Context, HeadlessPlatform, HeadlessWindow, Window, WindowHandle, point, px};
use ui_tokens::ThemeMode;

use super::tests::{add_presentation_frames, open_test_shell};
use crate::{DesktopAppState, DesktopRoute, DesktopShellView, DocViewMode, ThemePreference};

pub(super) struct Desktop {
    pub(super) platform: std::rc::Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    pub(super) window: HeadlessWindow,
}

impl Desktop {
    pub(super) fn new_sized(state: DesktopAppState, width: u32, height: u32) -> Self {
        let (platform, app, handle, window) = open_test_shell(state, width, height);
        let desktop = Self {
            platform,
            app,
            handle,
            window,
        };
        desktop.frame();
        desktop
    }

    fn new(state: DesktopAppState) -> Self {
        Self::new_sized(state, 1280, 800)
    }

    pub(super) fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    pub(super) fn inspect<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app.update(|cx| self.handle.update(cx, f).unwrap())
    }

    pub(super) fn change(&self, f: impl FnOnce(&mut DesktopAppState)) {
        self.inspect(|shell, _, cx| {
            f(&mut shell.state);
            cx.notify();
        });
        self.frame();
    }

    fn click_at(&self, id: &str, fraction: f32) {
        let p = self.inspect(|_, window, _| {
            let b = window.frame_snapshot().elements[id].bounds;
            point(px(b.x + b.width * fraction), px(b.y + b.height / 2.0))
        });
        self.window.simulate_click(p);
        self.frame();
    }

    fn click(&self, id: &str) {
        self.click_at(id, 0.5);
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            ui::AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse(key).unwrap(), cx);
                })
                .unwrap();
        });
        self.frame();
    }

    fn tab_to(&self, id: &str) {
        assert!(
            (0..160).any(|_| {
                self.key("tab");
                self.inspect(|_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get(id)
                        .is_some_and(|el| el.focused)
                })
            }),
            "Tab did not reach {id}"
        );
    }

    fn scroll_at(&self, id: &str, dy: f32) {
        let position = self.inspect(|_, window, _| {
            let b = window.frame_snapshot().elements[id].bounds;
            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
        });
        self.window
            .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
        self.window
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position,
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        self.frame();
    }

    pub(super) fn evidence(&self, file: &str) {
        let Some(dir) = std::env::var_os("DESKTOP_24E2B_EVIDENCE") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (image, expected) = self.inspect(|_, window, _| {
            let vp = window.viewport_size();
            (
                window.render_to_image().unwrap(),
                (f32::from(vp.width) as u32, f32::from(vp.height) as u32),
            )
        });
        assert_eq!(image.dimensions(), expected);
        image.save(dir.join(file)).unwrap();
    }

    fn assert_font(&self, style: EditorFontStyle, size: u8) {
        self.inspect(|shell, _, cx| {
            assert_eq!(shell.state.editor_font.style, style);
            assert_eq!(shell.state.editor_font.size(), size);
            let host = shell.editor_host();
            let editors = shell
                .state
                .split
                .panes
                .iter()
                .map(|pane| host.pane_entity(pane.id).unwrap())
                .chain(host.peek_entity());
            for editor in editors {
                assert_eq!(editor.read(cx).editor_font_style(), style);
                assert_eq!(editor.read(cx).editor_font_size(), f32::from(size));
            }
        });
    }
}

#[test]
fn settings_apply_editor_font_to_both_split_panes_and_center_peek() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    state.sidebar.open = true;
    state.open_doc_in_active_pane("doc-arch");
    state.open_doc_in_split_with_mode("doc-arch".into(), DocViewMode::Page);
    let desktop = Desktop::new(state);

    // Mount CenterPeek first. Settings dismisses the modal but keeps its editor in the host.
    desktop.change(|state| state.open_peek_view_with_mode("doc-arch", Some(DocViewMode::Page)));
    desktop.inspect(|shell, _, _| assert!(shell.editor_host().peek_entity().is_some()));
    desktop.change(|state| state.peek_view.close());
    desktop.assert_font(Sans, 16);
    desktop.evidence("desktop-font-sans-16-light.png");

    desktop.click("desktop.sidebar.settings");
    desktop.click("desktop.settings.editor");
    for size in [12_u8, 16, 18, 24] {
        desktop.change(|state| state.editor_font.set_size(size));
        let center = desktop.inspect(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let track = elements["desktop.settings.font.size"].bounds;
            let thumb = elements["desktop.settings.font.size.thumb"].bounds;
            let fraction = f32::from(size - 12) / 12.0;
            let expected_left = track.x + (track.width - 14.0) * fraction;
            assert_eq!((thumb.width, thumb.height), (14.0, 14.0));
            assert!(
                (thumb.x - expected_left).abs() <= 0.5,
                "size {size}: thumb {thumb:?}, track {track:?}, expected_left {expected_left}"
            );
            assert!(
                thumb.x >= track.x - 0.5,
                "size {size}: {thumb:?} < {track:?}"
            );
            assert!(
                thumb.x + thumb.width <= track.x + track.width + 0.5,
                "size {size}: {thumb:?} > {track:?}"
            );
            point(
                px(thumb.x + thumb.width / 2.0),
                px(thumb.y + thumb.height / 2.0),
            )
        });
        desktop.window.simulate_click(center);
        desktop.frame();
        desktop.assert_font(Sans, size);
    }
    desktop.change(|state| state.editor_font.set_size(16));
    desktop.evidence("desktop-settings-font-slider-light.png");
    desktop.click("desktop.settings.close");

    for (choice, style, size, theme, file) in [
        (
            "desktop.settings.font.serif",
            Serif,
            20,
            ThemePreference::Light,
            "desktop-font-serif-20-light.png",
        ),
        (
            "desktop.settings.font.mono",
            Mono,
            14,
            ThemePreference::Dark,
            "desktop-font-mono-14-dark.png",
        ),
    ] {
        desktop.click("desktop.sidebar.settings");
        desktop.click("desktop.settings.editor");
        desktop.click(choice);
        desktop.click_at("desktop.settings.font.size", f32::from(size - 12) / 12.0);
        desktop.assert_font(style, size);
        desktop.key("right");
        desktop.assert_font(style, size + 1);
        desktop.key("left");
        desktop.assert_font(style, size);
        desktop.click("desktop.settings.close");
        desktop.change(|state| state.set_theme_preference(theme));
        desktop.evidence(file);

        desktop.change(|state| state.open_peek_view_with_mode("doc-arch", Some(DocViewMode::Page)));
        desktop.inspect(|shell, _, _| assert!(shell.editor_host().peek_entity().is_some()));
        desktop.assert_font(style, size);
        desktop.key("escape");
    }
}

fn count_pixels(
    image: &image::RgbaImage,
    bounds: ui::SnapshotRect,
    height_limit: Option<f32>,
    predicate: impl Fn([u8; 4]) -> bool,
) -> usize {
    let x0 = (bounds.x.floor() as i32).max(0) as u32;
    let y0 = (bounds.y.floor() as i32).max(0) as u32;
    let h = height_limit.map_or(bounds.height, |limit| bounds.height.min(limit));
    let x1 = ((bounds.x + bounds.width).ceil() as u32).min(image.width());
    let y1 = ((bounds.y + h).ceil() as u32).min(image.height());
    let mut matches = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            if predicate(image.get_pixel(x, y).0) {
                matches += 1;
            }
        }
    }
    matches
}

fn is_accent([r, g, b, a]: [u8; 4]) -> bool {
    a > 200 && b > r.saturating_add(100) && b > g.saturating_add(40)
}

fn is_pure_white([r, g, b, a]: [u8; 4]) -> bool {
    a == 255 && r >= 252 && g >= 252 && b >= 252
}

#[test]
fn settings_modal_keyboard_navigation_shows_focus_rings_and_configures_editor_font() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    state.sidebar.open = true;
    state.open_doc_in_active_pane("doc-arch");
    let desktop = Desktop::new(state);

    desktop.click("desktop.sidebar.settings");
    desktop.tab_to("desktop.settings.editor");
    desktop.inspect(|_, window, _| {
        let image = window.render_to_image().unwrap();
        let elements = &window.frame_snapshot().elements;
        assert!(elements["desktop.settings.editor"].focused);
        assert!(
            count_pixels(
                &image,
                elements["desktop.settings.editor"].bounds,
                None,
                is_accent
            ) > 40
        );
        assert_eq!(
            count_pixels(
                &image,
                elements["desktop.settings.appearance"].bounds,
                None,
                is_accent,
            ),
            0
        );
    });
    desktop.evidence("after-settings-focus-editor-light.png");
    desktop.key("enter");

    desktop.tab_to("desktop.settings.font.serif");
    desktop.inspect(|_, window, _| {
        let image = window.render_to_image().unwrap();
        let elements = &window.frame_snapshot().elements;
        assert!(elements["desktop.settings.font.serif"].focused);
        // Serif shows a visible keyboard focus ring while Sans visibly retains its active pill.
        assert!(
            count_pixels(
                &image,
                elements["desktop.settings.font.serif"].bounds,
                None,
                is_accent,
            ) > 40
        );
        assert_eq!(
            count_pixels(
                &image,
                elements["desktop.settings.font.sans"].bounds,
                None,
                is_accent,
            ),
            0
        );
        assert!(
            count_pixels(
                &image,
                elements["desktop.settings.font.sans"].bounds,
                None,
                is_pure_white,
            ) > 400
        );
        assert_eq!(
            count_pixels(
                &image,
                elements["desktop.settings.font.mono"].bounds,
                None,
                is_pure_white,
            ),
            0
        );
        assert_eq!(
            count_pixels(
                &image,
                elements["desktop.settings.font.size"].bounds,
                Some(4.0),
                is_accent,
            ),
            0
        );
        assert_eq!(
            count_pixels(
                &image,
                elements["desktop.settings.close"].bounds,
                None,
                is_accent,
            ),
            0
        );
    });
    desktop.evidence("after-settings-focus-serif-light.png");
    desktop.key("enter");
    desktop.assert_font(Serif, 16);

    for id in ["desktop.settings.font.mono", "desktop.settings.font.custom"] {
        desktop.key("tab");
        desktop.inspect(|_, window, _| {
            assert!(window.frame_snapshot().elements[id].focused);
        });
    }
    desktop.key("tab");
    desktop.inspect(|_, window, _| {
        let image = window.render_to_image().unwrap();
        let elements = &window.frame_snapshot().elements;
        assert!(elements["desktop.settings.font.size"].focused);
        assert!(
            count_pixels(
                &image,
                elements["desktop.settings.font.size"].bounds,
                Some(4.0),
                is_accent,
            ) > 100
        );
    });
    desktop.evidence("after-settings-focus-slider-light.png");
    for _ in 0..4 {
        desktop.key("right");
    }
    desktop.assert_font(Serif, 20);

    desktop.key("shift-tab");
    desktop.inspect(|_, window, _| {
        assert!(window.frame_snapshot().elements["desktop.settings.font.custom"].focused);
    });
    desktop.key("tab");
    desktop.key("home");
    desktop.assert_font(Serif, 12);
    desktop.key("end");
    desktop.assert_font(Serif, 24);

    // Tab across the remaining Editor controls to the Close button, verify focus ring, and dismiss with Enter.
    desktop.tab_to("desktop.settings.close");
    desktop.inspect(|_, window, _| {
        let image = window.render_to_image().unwrap();
        let elements = &window.frame_snapshot().elements;
        assert!(elements["desktop.settings.close"].focused);
        assert!(
            count_pixels(
                &image,
                elements["desktop.settings.close"].bounds,
                None,
                is_accent
            ) > 20
        );
    });
    desktop.evidence("after-settings-focus-close-light.png");
    desktop.key("enter");
    desktop.inspect(|_, window, _| {
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.settings.modal")
        );
    });

    // Mouse focus suppresses focus-visible rings; Dark mode keyboard Tab renders them cleanly.
    desktop.change(|state| state.set_theme_preference(ThemePreference::Dark));
    desktop.click("desktop.sidebar.settings");
    desktop.click("desktop.settings.editor");
    desktop.inspect(|_, window, _| {
        let image = window.render_to_image().unwrap();
        let elements = &window.frame_snapshot().elements;
        assert!(elements["desktop.settings.editor"].focused);
        assert_eq!(
            count_pixels(
                &image,
                elements["desktop.settings.editor"].bounds,
                None,
                is_accent
            ),
            0
        );
    });
    desktop.tab_to("desktop.settings.font.sans");
    desktop.inspect(|_, window, _| {
        let image = window.render_to_image().unwrap();
        let elements = &window.frame_snapshot().elements;
        assert!(elements["desktop.settings.font.sans"].focused);
        assert!(
            count_pixels(
                &image,
                elements["desktop.settings.font.sans"].bounds,
                None,
                is_accent,
            ) > 40
        );
    });
    desktop.evidence("after-settings-focus-sans-dark.png");
}

#[test]
fn settings_modal_keyboard_tab_scrolls_offscreen_controls_into_view_on_short_windows() {
    let editor_stops = [
        ("desktop.settings.font.sans", None, true),
        ("desktop.settings.font.serif", None, true),
        ("desktop.settings.font.mono", None, true),
        ("desktop.settings.font.custom", None, true),
        ("desktop.settings.font.size", Some(4.0), true),
        ("desktop.settings.mode.trigger", None, true),
        ("desktop.settings.editor.auto_title_new_doc", None, false),
        ("desktop.settings.editor.display_add_icon", None, false),
        ("desktop.settings.editor.code_line_numbers", None, false),
        ("desktop.settings.page_width.standard", None, true),
        ("desktop.settings.page_width.full", None, true),
    ];
    for (w, h) in [(700, 480), (640, 400), (390, 640)] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        state.open_settings();
        let desktop = Desktop::new_sized(state, w, h);

        desktop.tab_to("desktop.settings.editor");
        desktop.key("enter");
        desktop.tab_to("desktop.settings.storage");
        let assert_stop = |label: &str, id: &str, top_strip: Option<f32>, accent_ring: bool| {
            desktop.inspect(|_, window, _| {
                let image = window.render_to_image().unwrap();
                let elements = &window.frame_snapshot().elements;
                let pane = elements["desktop.settings.scroll"].bounds;
                let rect = elements[id].bounds;
                assert!(elements[id].focused, "{label}");
                assert!(
                    rect.y >= pane.y && rect.bottom() <= pane.bottom(),
                    "{label} {rect:?} not inside scroll pane {pane:?}"
                );
                if accent_ring {
                    assert!(
                        count_pixels(&image, rect, top_strip, is_accent) > 30,
                        "{label} missing visible focus ring"
                    );
                }
            });
        };
        for (id, top_strip, accent_ring) in editor_stops {
            desktop.key("tab");
            if id == "desktop.settings.font.size" {
                desktop.key("end");
                desktop.assert_font(Sans, 24);
                if (w, h) == (700, 480) {
                    desktop.evidence("after-settings-700x480-slider-light.png");
                    desktop.scroll_at("desktop.settings.scroll", 400.0);
                    desktop.inspect(|_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        assert!(
                            elements[id].bounds.bottom()
                                > elements["desktop.settings.scroll"].bounds.bottom()
                        );
                    });
                    desktop.key("right");
                    desktop.assert_font(Sans, 24);
                }
            }
            if (w, h) == (700, 480) && id == "desktop.settings.page_width.standard" {
                crate::wasm_entry::TEST_PAGE_WIDTH.with_borrow_mut(|saved| *saved = None);
                desktop.scroll_at("desktop.settings.scroll", 400.0);
                desktop.inspect(|_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    assert!(elements[id].focused);
                    assert!(
                        elements[id].bounds.bottom()
                            > elements["desktop.settings.scroll"].bounds.bottom()
                    );
                });
                desktop.key("space");
                desktop.inspect(|shell, _, _| {
                    assert!(!shell.state.full_width_layout());
                    assert_eq!(
                        crate::wasm_entry::TEST_PAGE_WIDTH.with_borrow(Clone::clone),
                        None
                    );
                });
            }
            assert_stop(&format!("{w}x{h} {id}"), id, top_strip, accent_ring);
        }
        if (w, h) == (700, 480) {
            desktop.evidence("after-settings-700x480-page-width-light.png");
        }

        // Shift+Tab back up from Full width to Page mode option; every stop stays inside scroll pane.
        for &(id, top_strip, accent_ring) in editor_stops[..editor_stops.len() - 1].iter().rev() {
            desktop.key("shift-tab");
            assert_stop(&format!("{w}x{h} reverse {id}"), id, top_strip, accent_ring);
        }
    }

    // Wide-but-short window (800x260): left sidebar navigation scrolls About into view on Tab.
    let mut wide_short = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    wide_short.open_settings();
    let short_nav = Desktop::new_sized(wide_short, 800, 260);
    short_nav.tab_to("desktop.settings.about");
    short_nav.inspect(|_, window, _| {
        let image = window.render_to_image().unwrap();
        let elements = &window.frame_snapshot().elements;
        let nav = elements["desktop.settings.navigation"].bounds;
        let about = elements["desktop.settings.about"].bounds;
        assert!(elements["desktop.settings.about"].focused);
        assert!(
            about.y >= nav.y && about.bottom() <= nav.bottom(),
            "about {about:?} not inside navigation {nav:?}"
        );
        assert!(count_pixels(&image, about, None, is_accent) > 30);
    });
    short_nav.key("enter");
    short_nav.scroll_at("desktop.settings.navigation.scroll", 400.0);
    short_nav.inspect(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        assert!(
            elements["desktop.settings.about"].bounds.bottom()
                > elements["desktop.settings.navigation"].bounds.bottom()
        );
    });
    short_nav.key("space");
    short_nav.inspect(|_, window, _| {
        let image = window.render_to_image().unwrap();
        let elements = &window.frame_snapshot().elements;
        let nav = elements["desktop.settings.navigation"].bounds;
        let about = elements["desktop.settings.about"].bounds;
        assert!(about.y >= nav.y && about.bottom() <= nav.bottom());
        assert!(count_pixels(&image, about, None, is_accent) > 30);
    });
}

const TOOLBAR_MORE: &str = "chrome.edgeless_toolbar.quick_more";
const PRESENT: &str = "chrome.edgeless_toolbar.quick_more_menu.present";
const FULLSCREEN: &str = "chrome.edgeless_toolbar.presentation.fullscreen";
const STOP: &str = "chrome.edgeless_toolbar.presentation.stop";

fn presentation_desktop() -> Desktop {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    state.sidebar.open = true;
    state.open_doc_in_active_pane("doc-arch");
    state.open_doc_in_split_with_mode("doc-board".into(), DocViewMode::Edgeless);
    state.inspector_tab = Some(crate::DocInspectorTab::Outline);
    let desktop = Desktop::new(state);
    desktop.inspect(|shell, _, cx| {
        shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap()
            .update(cx, add_presentation_frames);
    });
    desktop.frame();
    desktop
}

fn assert_presentation_shell(desktop: &Desktop, stage: bool, split: bool, inspector: bool) {
    desktop.inspect(|shell, window, cx| {
        let elements = &window.frame_snapshot().elements;
        for id in [
            "desktop.sidebar",
            "desktop.app_tabs",
            "desktop.workbench.topbar",
        ] {
            assert_eq!(elements.contains_key(id), !stage, "{id}");
        }
        assert_eq!(elements.contains_key("desktop.pane.1"), split && !stage);
        assert_eq!(
            elements.contains_key("desktop.inspector"),
            inspector && !stage
        );
        if stage {
            let viewport = elements["edgeless.viewport"].bounds;
            assert_eq!(
                (viewport.x, viewport.y, viewport.width, viewport.height),
                (0.0, 0.0, 1280.0, 800.0)
            );
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            assert!(editor.read(cx).is_presentation_fullscreen());
        }
    });
}

#[test]
fn presentation_stage_uses_the_window_and_exits_on_fullscreen_escape_or_stop() {
    let desktop = presentation_desktop();
    desktop.click(TOOLBAR_MORE);
    desktop.click(PRESENT);
    assert_presentation_shell(&desktop, true, true, true);
    desktop.evidence("desktop-present-stage-fullscreen-light.png");

    desktop.inspect(|_, window, _| {
        assert_eq!(
            window.frame_snapshot().elements["chrome.edgeless_toolbar.presentation.current"]
                .text
                .as_deref(),
            Some("1 / 2")
        );
    });
    desktop.click("chrome.edgeless_toolbar.presentation.next");
    desktop.click(FULLSCREEN);
    assert_presentation_shell(&desktop, false, true, true);
    desktop.evidence("desktop-present-pane-light.png");
    desktop.inspect(|_, window, _| {
        assert_eq!(
            window.frame_snapshot().elements["chrome.edgeless_toolbar.presentation.current"]
                .text
                .as_deref(),
            Some("2 / 2")
        );
    });
    for escape in [true, false] {
        if escape {
            desktop.click(FULLSCREEN);
        }
        assert_presentation_shell(&desktop, true, true, true);
        if escape {
            desktop.key("escape");
        } else {
            desktop.click(STOP);
        }
        assert_presentation_shell(&desktop, false, true, true);
        desktop.inspect(|_, window, _| {
            assert!(!window.frame_snapshot().elements.contains_key(FULLSCREEN));
        });
        if escape {
            desktop.click(TOOLBAR_MORE);
            desktop.click(PRESENT);
        }
    }

    desktop.change(|state| state.inspector_tab = None);
    desktop.click("desktop.topbar.1.present");
    assert_presentation_shell(&desktop, true, true, false);
    desktop.click(STOP);
    assert_presentation_shell(&desktop, false, true, false);
}

#[test]
fn presentation_stage_exits_when_the_route_tab_or_document_changes_or_the_pane_closes() {
    for action in ["route", "tab", "trash", "close"] {
        let desktop = presentation_desktop();
        desktop.click(TOOLBAR_MORE);
        desktop.click(PRESENT);
        let editor = desktop.inspect(|shell, _, _| {
            shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap()
        });
        desktop.change(|state| match action {
            "route" => state.navigate_active_pane(DesktopRoute::AllDocs),
            "tab" => {
                let pane = state.split.active_mut();
                let scope = pane.history.current().unwrap().scope.clone();
                pane.push_tab(
                    scope,
                    DesktopRoute::Doc("doc-board".into()),
                    DocViewMode::Edgeless,
                );
            }
            "trash" => assert!(state.trash_doc("doc-board")),
            "close" => assert!(state.split.close_pane(1)),
            _ => unreachable!(),
        });
        desktop.inspect(|_, window, cx| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.sidebar"), "{action}");
            assert!(
                elements.contains_key("desktop.workbench.topbar"),
                "{action}"
            );
            assert!(!editor.read(cx).is_presentation_fullscreen(), "{action}");
        });
    }
}

#[test]
fn center_peek_presentation_does_not_take_over_the_workbench() {
    let desktop = presentation_desktop();
    desktop
        .change(|state| state.open_peek_view_with_mode("doc-board", Some(DocViewMode::Edgeless)));
    desktop.inspect(|shell, window, cx| {
        shell
            .editor_host()
            .peek_entity()
            .unwrap()
            .update(cx, |editor, cx| editor.toggle_presentation(window, cx));
    });
    desktop.frame();
    desktop.click(FULLSCREEN);
    desktop.inspect(|shell, window, cx| {
        assert!(
            shell
                .editor_host()
                .peek_entity()
                .unwrap()
                .read(cx)
                .is_presentation_fullscreen()
        );
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.sidebar")
        );
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.workbench.topbar")
        );
    });
    desktop.key("escape");
    desktop.key("escape");
    desktop.inspect(|shell, window, _| {
        assert!(!shell.state.peek_view.is_open());
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.sidebar")
        );
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.workbench.topbar")
        );
    });
}

#[cfg(test)]
mod reference_open_menu_tests {
    use super::*;

    fn save_27d_evidence(desktop: &Desktop, file: &str) {
        desktop
            .platform
            .advance_clock(std::time::Duration::from_millis(250));
        desktop.frame();
        desktop
            .platform
            .advance_clock(std::time::Duration::from_millis(250));
        desktop.frame();
        let Some(dir) = std::env::var_os("EVIDENCE_27D_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (image, expected) = desktop.inspect(|_, window, _| {
            let vp = window.viewport_size();
            (
                window.render_to_image().unwrap(),
                (f32::from(vp.width) as u32, f32::from(vp.height) as u32),
            )
        });
        assert_eq!(image.dimensions(), expected);
        image.save(dir.join(file)).unwrap();
    }

    fn first_note_id(view: &playground::PlaygroundView) -> String {
        view.page_snapshot()
            .unwrap()
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|c| {
                matches!(
                    c.content,
                    blocksuite_playground_doc::read::BlockContent::Note { hidden: false, .. }
                )
            })
            .unwrap()
            .id
            .clone()
    }

    fn active_doc_reference_chip_center(
        desktop: &Desktop,
        target_page_id: &str,
    ) -> ui::Point<ui::Pixels> {
        use blocksuite_editor::{
            block_flow::{FlowTextLayout, page_geometry_with_full_width},
            rich_text::DecorationKind,
        };
        desktop.inspect(|shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            let editor = editor.read(cx);
            let layout = editor.flow_layout().unwrap();
            let (block, deco) = layout
                .blocks
                .iter()
                .find_map(|block| {
                    let text = block.body.text.as_ref()?;
                    let FlowTextLayout::Rich(rich) = &text.layout else {
                        return None;
                    };
                    let deco = rich.inline_decorations().iter().find(|d| {
                        matches!(
                            &d.kind,
                            DecorationKind::ReferenceChip(r) if r.page_id == target_page_id
                        )
                    })?;
                    Some((block, deco))
                })
                .expect("reference chip in layout");
            let text = block.body.text.as_ref().unwrap();
            let (origin, size) = editor.canvas_rect(window);
            let column = page_geometry_with_full_width(
                size.width.into(),
                editor.is_current_page_full_width(),
            )
            .column_x;
            point(
                origin.x + px(column + block.x + text.x) + deco.bounds.center().x,
                origin.y + px(block.y + text.y - editor.scroll_offset()) + deco.bounds.center().y,
            )
        })
    }

    fn find_reference_caret_in_editor(
        view: &playground::PlaygroundView,
        target_page_id: &str,
    ) -> playground::overlays::ActiveSelection {
        let layout = view.flow_layout().unwrap();
        let (block_id, offset) = layout
            .blocks
            .iter()
            .find_map(|block| {
                let text = block.body.text.as_ref()?;
                let blocksuite_editor::block_flow::FlowTextLayout::Rich(rich) = &text.layout else {
                    return None;
                };
                let deco = rich.inline_decorations().iter().find(|d| {
                    matches!(
                        &d.kind,
                        blocksuite_editor::rich_text::DecorationKind::ReferenceChip(r)
                            if r.page_id == target_page_id
                    )
                })?;
                Some((block.block_id.clone(), deco.source_utf16.start as usize))
            })
            .expect("reference chip block and offset");
        playground::overlays::ActiveSelection::caret(block_id, offset)
    }

    fn append_reference_block_in_editor(
        shell: &mut DesktopShellView,
        editor: ui::Entity<playground::PlaygroundView>,
        block_id: &str,
        target_page_id: &str,
        cx: &mut Context<DesktopShellView>,
    ) {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use y_octo::{Any, TextAttributes};
        editor.update(cx, |view, cx| {
            let doc_id = view.active_doc_id().unwrap().to_string();
            let note_id = first_note_id(view);
            view.edit_document(cx, |doc| {
                let page = doc.workspace.page_mut(&doc_id).unwrap();
                page.add_block(
                    block_id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: " ".into(),
                    },
                    Some(&note_id),
                    Some(0),
                    9_001,
                )
                .unwrap();
                let ref_obj = [
                    ("type".to_string(), Any::String("LinkedPage".into())),
                    ("pageId".to_string(), Any::String(target_page_id.into())),
                ]
                .into_iter()
                .collect();
                page.format_text(
                    block_id,
                    "prop:text",
                    0,
                    1,
                    TextAttributes::from([(
                        "reference".to_string(),
                        Any::Object(Box::new(ref_obj)),
                    )]),
                    9_002,
                )
                .unwrap();
            });
        });
        shell.sync_editors(cx);
    }

    #[test]
    fn desktop_reference_open_menu_routes_split_peek_new_tab_and_peek_promotion() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04");
        state.sidebar.open = false;
        let desktop = Desktop::new(state);
        let home_doc = desktop.inspect(|shell, _, _| {
            shell
                .state
                .split
                .active()
                .active_route()
                .doc_id()
                .unwrap()
                .to_string()
        });

        // Open @reference `Open | ▾` in active pane (q-1 -> doc-sync) and capture Light/Dark evidence.
        desktop.inspect(|shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |view, cx| {
                let sel = find_reference_caret_in_editor(view, "doc-sync");
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(Some(sel)),
                    window,
                    cx,
                );
            });
        });
        desktop.frame();
        desktop
            .platform
            .advance_clock(std::time::Duration::from_millis(250));
        desktop.frame();
        desktop.click("overlay.link_popup.open_menu");
        save_27d_evidence(&desktop, "after-ref-open-menu-light.png");
        desktop.change(|state| state.set_theme_preference(ThemePreference::Dark));
        save_27d_evidence(&desktop, "after-ref-open-menu-dark.png");
        desktop.change(|state| state.set_theme_preference(ThemePreference::Light));

        // 0. Native desktop (`web_chrome = false`) ActiveView keeps tabs.len() == 1 & same tab_id.
        let initial_tab_id = desktop.inspect(|shell, _, _| {
            assert!(!shell.state.web_chrome);
            assert_eq!(shell.state.split.panes[0].tabs.len(), 1);
            shell.state.split.panes[0].active_tab().id
        });
        desktop.click("overlay.link_popup.open_doc");
        desktop.inspect(|shell, _, _| {
            let pane = &shell.state.split.panes[0];
            assert_eq!(
                pane.tabs.len(),
                1,
                "ActiveView must navigate in-place without adding a tab"
            );
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert_eq!(pane.active_route().doc_id(), Some("doc-sync"));
        });
        desktop.change(|state| {
            let scope = state.current_scope();
            state
                .split
                .active_mut()
                .navigate(scope, DesktopRoute::Doc(home_doc.clone()), None);
            state.split.sync_app_tab();
        });
        desktop.inspect(|shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |view, cx| {
                let sel = find_reference_caret_in_editor(view, "doc-sync");
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(Some(sel)),
                    window,
                    cx,
                );
            });
        });
        desktop.frame();
        desktop.click("overlay.link_popup.open_menu");

        // 1. Open in split view -> creates 2 panes, pane 1 shows `doc-sync`.
        desktop.click("overlay.link_popup.open_menu.split_view");
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes.len(), 2);
            assert_eq!(
                shell.state.split.panes[1].active_route().doc_id(),
                Some("doc-sync")
            );
        });
        desktop.change(|state| {
            assert!(state.split.close_pane(1));
        });

        // 2. Open in new tab -> pushes a fresh tab for `doc-sync` each time (`open_header_doc_in_new_tab`).
        desktop.inspect(|shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |view, cx| {
                let sel = find_reference_caret_in_editor(view, "doc-sync");
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(Some(sel)),
                    window,
                    cx,
                );
            });
        });
        desktop.frame();
        desktop.click("overlay.link_popup.open_menu");
        desktop.click("overlay.link_popup.open_menu.new_tab");
        let sync_tab_id_1 = desktop.inspect(|shell, _, _| {
            let pane = &shell.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 2);
            assert_eq!(pane.active_route().doc_id(), Some("doc-sync"));
            pane.active_tab().id
        });
        desktop.change(|state| {
            state.split.panes[0].select_tab(0);
            state.split.sync_app_tab();
        });
        desktop.inspect(|shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |view, cx| {
                let sel = find_reference_caret_in_editor(view, "doc-sync");
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(Some(sel)),
                    window,
                    cx,
                );
            });
        });
        desktop.frame();
        desktop.click("overlay.link_popup.open_menu");
        desktop.click("overlay.link_popup.open_menu.new_tab");
        let sync_tab_id_2 = desktop.inspect(|shell, _, _| {
            let pane = &shell.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 3);
            assert_eq!(pane.active_route().doc_id(), Some("doc-sync"));
            let id = pane.active_tab().id;
            assert_ne!(id, sync_tab_id_1);
            id
        });
        desktop.change(|state| {
            state.split.close_app_tab(sync_tab_id_2);
            state.split.close_app_tab(sync_tab_id_1);
            state.split.panes[0].select_tab(0);
            state.split.sync_app_tab();
        });

        // 3. Open in center peek -> opens PeekView on `doc-sync`; from inside Peek,
        //    `Open in center peek` switches Peek target, and `Open this doc` closes Peek & opens main pane.
        desktop.inspect(|shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |view, cx| {
                let sel = find_reference_caret_in_editor(view, "doc-sync");
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(Some(sel)),
                    window,
                    cx,
                );
            });
        });
        desktop.frame();
        desktop.click("overlay.link_popup.open_menu");
        desktop.click("overlay.link_popup.open_menu.center_peek");
        desktop.inspect(|shell, _, _| {
            assert!(shell.state.peek_view.is_open());
            assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some("doc-sync"));
        });

        desktop.inspect(|shell, _, cx| {
            let peek = shell.editor_host().peek_entity().unwrap();
            append_reference_block_in_editor(shell, peek.clone(), "peek-ref-arch", "doc-arch", cx);
        });
        desktop.frame();
        desktop.inspect(|shell, window, cx| {
            let peek = shell.editor_host().peek_entity().unwrap();
            peek.update(cx, |view, cx| {
                let sel = find_reference_caret_in_editor(view, "doc-arch");
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(Some(sel)),
                    window,
                    cx,
                );
            });
        });
        desktop.frame();
        desktop.click("overlay.link_popup.open_menu");
        desktop.click("overlay.link_popup.open_menu.center_peek");
        desktop.inspect(|shell, _, _| {
            assert!(shell.state.peek_view.is_open());
            assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some("doc-arch"));
        });

        // Ensure ActiveView inside Peek closes Peek and reuses the active tab ID (no new tab).
        desktop.inspect(|shell, window, cx| {
            let peek = shell.editor_host().peek_entity().unwrap();
            peek.update(cx, |view, cx| {
                let sel = find_reference_caret_in_editor(view, "doc-board");
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(Some(sel)),
                    window,
                    cx,
                );
            });
        });
        desktop.frame();
        desktop.click("overlay.link_popup.open_menu");
        desktop.click("overlay.link_popup.open_menu.active_view");
        desktop.inspect(|shell, _, _| {
            assert!(!shell.state.peek_view.is_open());
            assert_eq!(shell.state.split.panes[0].tabs.len(), 1);
            assert_eq!(shell.state.split.panes[0].active_tab().id, initial_tab_id);
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some("doc-board")
            );
        });
    }

    #[test]
    fn desktop_embed_linked_doc_open_menu_routes_and_evidence() {
        use blocksuite_playground_doc::schema::BlockSpec;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04");
        state.sidebar.open = false;
        let desktop = Desktop::new(state);
        desktop.inspect(|shell, _, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |view, cx| {
                let doc_id = view.active_doc_id().unwrap().to_string();
                let note_id = first_note_id(view);
                view.edit_document(cx, |doc| {
                    doc.workspace
                        .page_mut(&doc_id)
                        .unwrap()
                        .add_block(
                            "e-top-arch",
                            BlockSpec::EmbedLinkedDoc {
                                page_id: "doc-arch".into(),
                                style: "horizontal".into(),
                                caption: String::new(),
                            },
                            Some(&note_id),
                            None,
                            9_010,
                        )
                        .unwrap();
                });
            });
            shell.sync_editors(cx);
        });
        desktop.frame();

        let select_card = || {
            desktop.inspect(|shell, window, cx| {
                let editor = shell
                    .editor_host()
                    .pane_entity(shell.state.split.active().id)
                    .unwrap();
                editor.update(cx, |view, cx| {
                    view.dispatch_overlay(
                        playground::overlays::OverlayEvent::SelectBlock("e-top-arch".into()),
                        window,
                        cx,
                    );
                });
            });
            desktop.frame();
        };
        select_card();
        desktop.click("overlay.embed_toolbar.open_menu_trigger");
        save_27d_evidence(&desktop, "after-embed-open-menu-light.png");
        desktop.change(|state| state.set_theme_preference(ThemePreference::Dark));
        save_27d_evidence(&desktop, "after-embed-open-menu-dark.png");
        desktop.change(|state| state.set_theme_preference(ThemePreference::Light));

        // Split view
        desktop.click("overlay.embed_toolbar.open_menu.split_view");
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes.len(), 2);
            assert_eq!(
                shell.state.split.panes[1].active_route().doc_id(),
                Some("doc-arch")
            );
        });
        desktop.change(|state| {
            assert!(state.split.close_pane(1));
        });
        // The new pane took focus, so the source pane ended its block selection.
        select_card();

        // Center peek
        desktop.click("overlay.embed_toolbar.open_menu_trigger");
        desktop.click("overlay.embed_toolbar.open_menu.center_peek");
        desktop.inspect(|shell, _, _| {
            assert!(shell.state.peek_view.is_open());
            assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some("doc-arch"));
        });
        desktop.change(|state| state.peek_view.close());

        // New tab
        desktop.click("overlay.embed_toolbar.open_menu_trigger");
        desktop.click("overlay.embed_toolbar.open_menu.new_tab");
        desktop.inspect(|shell, _, _| {
            let pane = &shell.state.split.panes[0];
            assert!(pane.tabs.len() >= 2);
            assert_eq!(pane.active_route().doc_id(), Some("doc-arch"));
        });
    }

    #[test]
    fn desktop_new_tab_url_includes_mode_block_and_element_ids() {
        let full = crate::editor_host::references::desktop_new_tab_url(
            "ws/1",
            "doc:sync",
            Some(DocViewMode::Edgeless),
            &["b-1".into(), String::new(), "b 2".into()],
            &["el:1".into()],
        );
        assert_eq!(
            full,
            "/desktop/?workspace=ws%2F1&doc=doc%3Async&mode=edgeless&blockIds=b-1,b%202&elementIds=el%3A1"
        );
        let minimal =
            crate::editor_host::references::desktop_new_tab_url("ws1", "doc1", None, &[], &[]);
        assert_eq!(minimal, "/desktop/?workspace=ws1&doc=doc1");
    }

    #[test]
    fn desktop_embed_linked_doc_modifiers_and_middle_click_route_correctly() {
        use blocksuite_playground_doc::schema::BlockSpec;
        use ui::{
            Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        };

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04");
        state.sidebar.open = false;
        let desktop = Desktop::new(state);
        let home_doc = desktop.inspect(|shell, _, _| {
            shell
                .state
                .split
                .active()
                .active_route()
                .doc_id()
                .unwrap()
                .to_string()
        });
        desktop.inspect(|shell, _, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |view, cx| {
                let doc_id = view.active_doc_id().unwrap().to_string();
                let note_id = first_note_id(view);
                view.edit_document(cx, |doc| {
                    let page = doc.workspace.page_mut(&doc_id).unwrap();
                    page.add_block(
                        "e-mod-arch",
                        BlockSpec::EmbedLinkedDoc {
                            page_id: "doc-arch".into(),
                            style: "horizontal".into(),
                            caption: String::new(),
                        },
                        Some(&note_id),
                        None,
                        9_020,
                    )
                    .unwrap();
                    let params = [("mode".to_string(), y_octo::Any::String("edgeless".into()))]
                        .into_iter()
                        .collect();
                    page.set_block_prop(
                        "e-mod-arch",
                        "prop:params",
                        y_octo::SessionValue::Any(y_octo::Any::Object(Box::new(params))),
                        9_021,
                    )
                    .unwrap();
                });
            });
            shell.sync_editors(cx);
        });
        desktop.frame();

        let card_center = desktop.inspect(|shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            let editor = editor.read(cx);
            let layout = editor.flow_layout().unwrap();
            let block = layout.block("e-mod-arch").unwrap();
            let rect = block.rect();
            let (origin, size) = editor.canvas_rect(window);
            let column = playground::block_flow::page_geometry_with_full_width(
                size.width.into(),
                editor.is_current_page_full_width(),
            )
            .column_x;
            ui::point(
                origin.x + ui::px(column + rect.x + rect.w * 0.5),
                origin.y + ui::px(rect.y + rect.h * 0.5 - editor.scroll_offset()),
            )
        });

        let click_card = |desktop: &Desktop, button: MouseButton, modifiers: Modifiers| {
            desktop
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: card_center,
                    modifiers,
                    ..Default::default()
                }));
            desktop
                .window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position: card_center,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }));
            desktop
                .window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position: card_center,
                    modifiers,
                    click_count: 1,
                }));
            desktop.frame();
        };

        // 1. Plain left click selects card & shows toolbar without navigating.
        click_card(&desktop, MouseButton::Left, Modifiers::default());
        desktop.inspect(|shell, _, _| {
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(home_doc.as_str())
            );
            assert_eq!(shell.state.split.panes[0].tabs.len(), 1);
        });
        assert!(desktop.inspect(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .contains_key("overlay.embed_toolbar.open")
        }));

        // 2. Cmd/Ctrl + Left opens card doc in new tab.
        click_card(
            &desktop,
            MouseButton::Left,
            Modifiers {
                platform: true,
                ..Modifiers::default()
            },
        );
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes[0].tabs.len(), 2);
            assert_eq!(
                shell.state.split.panes[0].active_route().doc_id(),
                Some("doc-arch")
            );
            assert_eq!(
                shell.state.split.panes[0].active_tab().mode,
                DocViewMode::Edgeless
            );
        });
        desktop.change(|state| {
            let id = state.split.panes[0].tabs[1].id;
            state.split.close_app_tab(id);
            let scope = state.current_scope();
            state.split.active_mut().navigate(
                scope,
                crate::split_view::DesktopRoute::Doc(home_doc.clone()),
                None,
            );
        });
        desktop.frame();

        // 3. Middle click opens card doc in new tab.
        click_card(&desktop, MouseButton::Middle, Modifiers::default());
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes[0].tabs.len(), 2);
            assert_eq!(
                shell.state.split.panes[0].active_route().doc_id(),
                Some("doc-arch")
            );
        });
        desktop.change(|state| {
            let id = state.split.panes[0].tabs[1].id;
            state.split.close_app_tab(id);
            let scope = state.current_scope();
            state.split.active_mut().navigate(
                scope,
                crate::split_view::DesktopRoute::Doc(home_doc.clone()),
                None,
            );
        });
        desktop.frame();

        // 4. Cmd/Ctrl + Alt + Left opens card doc in split view.
        click_card(
            &desktop,
            MouseButton::Left,
            Modifiers {
                platform: true,
                alt: true,
                ..Modifiers::default()
            },
        );
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes.len(), 2);
            assert_eq!(
                shell.state.split.panes[1].active_route().doc_id(),
                Some("doc-arch")
            );
        });
    }

    #[test]
    fn desktop_inline_reference_modifiers_and_middle_click_route_correctly() {
        use ui::{
            Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        };

        let click_chip = |desktop: &Desktop, button: MouseButton, modifiers: Modifiers| {
            let at = active_doc_reference_chip_center(desktop, "doc-sync");
            desktop
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: at,
                    modifiers,
                    ..Default::default()
                }));
            desktop
                .window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position: at,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }));
            desktop
                .window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position: at,
                    modifiers,
                    click_count: 1,
                }));
            desktop.frame();
        };

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04");
        state.sidebar.open = false;
        let desktop = Desktop::new(state);
        let home_doc = desktop.inspect(|shell, _, _| {
            shell
                .state
                .split
                .active()
                .active_route()
                .doc_id()
                .unwrap()
                .to_string()
        });

        // 1. Middle-click opens in new tab.
        click_chip(&desktop, MouseButton::Middle, Modifiers::default());
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes[0].tabs.len(), 2);
            assert_eq!(
                shell.state.split.panes[0].active_route().doc_id(),
                Some("doc-sync")
            );
        });
        desktop.change(|state| {
            let id = state.split.panes[0].tabs[1].id;
            state.split.close_app_tab(id);
            state.open_doc_in_active_pane(&home_doc);
        });

        // 2. Cmd/Ctrl + Left click opens in new tab.
        click_chip(
            &desktop,
            MouseButton::Left,
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
        );
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes[0].tabs.len(), 2);
            assert_eq!(
                shell.state.split.panes[0].active_route().doc_id(),
                Some("doc-sync")
            );
        });
        desktop.change(|state| {
            let id = state.split.panes[0].tabs[1].id;
            state.split.close_app_tab(id);
            state.open_doc_in_active_pane(&home_doc);
        });

        // 3. Alt + Left click at >= 640px opens in split view; Cmd/Ctrl + Alt + Left also opens split view.
        click_chip(
            &desktop,
            MouseButton::Left,
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
        );
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes.len(), 2);
            assert_eq!(
                shell.state.split.panes[1].active_route().doc_id(),
                Some("doc-sync")
            );
        });
        desktop.change(|state| {
            assert!(state.split.close_pane(1));
        });

        click_chip(
            &desktop,
            MouseButton::Left,
            Modifiers {
                platform: true,
                alt: true,
                ..Modifiers::default()
            },
        );
        desktop.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes.len(), 2);
            assert_eq!(
                shell.state.split.panes[1].active_route().doc_id(),
                Some("doc-sync")
            );
        });
        desktop.change(|state| {
            assert!(state.split.close_pane(1));
        });

        // 4. Narrow (< 640px) Alt + Left does NOT open split view.
        let mut narrow_state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04");
        narrow_state.sidebar.open = false;
        let narrow = Desktop::new_sized(narrow_state, 500, 800);
        click_chip(
            &narrow,
            MouseButton::Left,
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
        );
        narrow.inspect(|shell, _, _| {
            assert_eq!(shell.state.split.panes.len(), 1);
        });
    }
}

#[cfg(test)]
mod doc_info {
    use super::*;

    #[test]
    fn synced_document_info_opens_a_shell_dialog_for_the_linked_document() {
        use blocksuite_playground_doc::{read::BlockContent, schema::BlockSpec};

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let source = state.create_new_doc(affine_store::directory::DocMode::Edgeless);
        let entry = state.store.docs.get_mut(&source).unwrap();
        let surface = entry
            .snapshot()
            .root
            .as_ref()
            .unwrap()
            .walk()
            .find(|block| matches!(block.content, BlockContent::Surface { .. }))
            .unwrap()
            .id
            .clone();
        entry
            .try_session_mut()
            .unwrap()
            .structural_edit(1_796_169_600_000, |page| {
                page.add_block(
                    "info-fixture",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: "doc-sync".into(),
                        caption: String::new(),
                    },
                    Some(&surface),
                    None,
                    1_796_169_600_000,
                )?;
                page.set_block_xywh(
                    "info-fixture",
                    [100.0, 100.0, 360.0, 240.0],
                    1_796_169_600_001,
                )?;
                Ok(())
            })
            .unwrap();
        entry.revision = entry.try_session_mut().unwrap().revision();
        {
            let snap = entry
                .try_session()
                .unwrap()
                .read_page_snapshot_arc()
                .unwrap();
            entry.set_snapshot(snap);
        }
        let desktop = Desktop::new(state);
        let title = desktop.inspect(|shell, _, _| {
            shell
                .state
                .route_title(&DesktopRoute::Doc("doc-sync".into()))
        });
        desktop.inspect(|shell, _, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |editor, cx| {
                editor.set_edgeless_zoom(1.0, cx);
                editor.set_edgeless_pan(0.0, 0.0, cx);
            });
        });
        desktop.frame();
        // At equal indices the default note covers the card. Use the same target after reordering.
        const INFO: &str = "edgeless.block.info-fixture.header.info";
        desktop.click(INFO);
        desktop.inspect(|shell, window, cx| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.header.dialog")
            );
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.update(cx, |editor, cx| {
                editor
                    .edit_page(cx, |page| {
                        page.set_block_index("info-fixture", "a1", 1_796_169_600_002)?;
                        Ok(())
                    })
                    .unwrap();
            });
        });
        desktop.frame();
        desktop.click(INFO);
        desktop.frame();
        desktop.inspect(|shell, window, _| {
            assert_eq!(
                shell.state.split.active().active_route(),
                &DesktopRoute::Doc(source.clone()),
            );
            let frame = window.frame_snapshot();
            assert!(frame.elements.contains_key("desktop.header.dialog"));
            assert_eq!(
                frame.elements["desktop.header.info.title"].text.as_deref(),
                Some(title.as_str())
            );
        });
    }
}
