//! Document headers and window-level desktop controls.

mod detail_header;
mod doc_link;
mod menu;
mod tabs;
mod title;

use super::page_header::{doc_icon::custom_icon_element, render_topbar_lock_control};
pub(super) use detail_header::render_detail_header;
pub(super) use menu::{HeaderOverlay, render_header_overlay};
pub(super) use tabs::{SavedTabs, ThreePaneDrag, render_app_tabs, render_split_dividers};
pub(super) use title::TitleEdit;

use ui::{
    Context, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, svg,
};

use super::{DesktopShellView, resize};
use crate::{DesktopPalette, SIDEBAR_TOGGLE_SVG, split_view::PaneId};

pub(crate) const HEADER_HEIGHT: f32 = 52.0;
pub(crate) const APP_TABS_HEIGHT: f32 = 40.0;
pub(super) const SPLIT_BREAKPOINT: f32 = 640.0;
const TIGHT_SPLIT_JOURNAL_BADGE_WIDTH: f32 = 58.0;

#[derive(Clone, PartialEq, Eq)]
struct DocTarget {
    workspace: String,
    pane: PaneId,
    tab: u64,
    doc: String,
}

impl DocTarget {
    fn pane_index(&self, shell: &DesktopShellView) -> Option<usize> {
        (shell.state.store.active_workspace().id == self.workspace)
            .then(|| {
                shell.state.split.panes.iter().position(|pane| {
                    pane.id == self.pane
                        && pane.active_tab().id == self.tab
                        && pane.active_route().doc_id() == Some(self.doc.as_str())
                })
            })
            .flatten()
    }

    fn activate(&self, shell: &mut DesktopShellView) -> bool {
        let Some(index) = self.pane_index(shell) else {
            return false;
        };
        shell.state.split.focus_pane(index);
        true
    }
}

/// The element identity and the snapshot ID of one control.
#[derive(Clone)]
pub(super) struct ControlId {
    element: ElementId,
    snapshot: ui::SnapshotId,
}

impl ControlId {
    fn new(element: impl Into<ElementId>, snapshot: ui::SnapshotId) -> Self {
        Self {
            element: element.into(),
            snapshot,
        }
    }
}

impl From<&'static str> for ControlId {
    fn from(name: &'static str) -> Self {
        Self::new(name, ui::snap_id!("{name}"))
    }
}

pub(super) fn button(
    id: impl Into<ControlId>,
    disabled: bool,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    button_with_hover(id, disabled, palette.bg_hover, palette, on_click)
}

fn button_with_hover(
    id: impl Into<ControlId>,
    disabled: bool,
    hover: ui::Hsla,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    let ControlId { element, snapshot } = id.into();
    let element = div()
        .id(element)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench.topbar")))
        .h(px(32.0))
        .flex_shrink(0.0)
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center();
    if disabled {
        element.opacity(0.3).cursor(ui::CursorStyle::Arrow)
    } else {
        element
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .focus_visible(move |s| s.bg(palette.bg_active))
            .on_click(on_click)
    }
}

fn glyph(icon: &'static [u8], color: ui::Hsla) -> impl IntoElement {
    svg().data(icon).w(px(18.0)).h(px(18.0)).text_color(color)
}

/// A square icon button: a 4px radius and the hover overlay of the web `IconButton`.
fn icon_frame(
    id: impl Into<ControlId>,
    disabled: bool,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    button_with_hover(id, disabled, palette.hover_overlay, palette, on_click)
        .w(px(32.0))
        .rounded(px(4.0))
}

fn icon_button(
    id: impl Into<ControlId>,
    icon: &'static [u8],
    disabled: bool,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    icon_frame(id, disabled, palette, on_click).child(glyph(icon, palette.text_secondary))
}

fn readonly_badge(
    ControlId { element, snapshot }: ControlId,
    label: &'static str,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    div()
        .id(element)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench.topbar")))
        .snapshot_text(label)
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .py(px(2.0))
        .bg(palette.bg_pill)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .line_height(px(20.0))
        .text_color(palette.text_secondary)
}

fn render_readonly_sqlite_badge(
    id: ControlId,
    label: &'static str,
    palette: DesktopPalette,
    journal_width: Option<f32>,
) -> Stateful<ui::Div> {
    readonly_badge(id, label, palette)
        .px(px(8.0))
        .when_some(journal_width, |badge, width| {
            let tight = width == TIGHT_SPLIT_JOURNAL_BADGE_WIDTH;
            badge
                .w(px(width))
                .px(px(if tight { 4.0 } else { 5.0 }))
                .text_size(px(if tight { 11.0 } else { 12.0 }))
                .flex()
                .justify_center()
        })
        .child(label)
}

fn render_explorer_readonly_badge(
    id: ControlId,
    label: &'static str,
    palette: DesktopPalette,
    theme: ui_tokens::ThemeMode,
    width: f32,
) -> Stateful<ui::Div> {
    if width >= 64.0 {
        let mut badge = render_readonly_sqlite_badge(id, label, palette, None).truncate();
        badge.style().max_size.width = Some(px(width).into());
        return badge;
    }
    let mut badge = readonly_badge(id, label, palette)
        .w(px(width))
        .h(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .data(ui_tokens::icons::LOCK.svg.as_bytes())
                .size(px(14.0))
                .text_color(palette.text_secondary),
        );
    badge
        .interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            crate::peek_view::tooltip_bubble(label, theme)
        }));
    badge
}

fn render_template_badge(
    ControlId { element, snapshot }: ControlId,
    label: &'static str,
    theme: ui_tokens::ThemeMode,
) -> impl IntoElement {
    let tokens = crate::theme_tokens_for(theme);
    let bg = crate::theme_color(
        tokens,
        "--affine-v2-button-templateLabelBackground",
        tokens.background_secondary,
    );
    let fg = crate::theme_color(tokens, "--affine-v2-button-primary", tokens.text_primary);
    div()
        .id(element)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench.topbar")))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .px(px(8.0))
        .py(px(2.0))
        .bg(bg)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .line_height(px(20.0))
        .text_color(fg)
        .child(label)
}

pub(super) fn sidebar_switch(
    id: &'static str,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    icon_button(
        id,
        SIDEBAR_TOGGLE_SVG,
        false,
        palette,
        cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)),
    )
    .on_mouse_move(cx.listener(DesktopShellView::hover_sidebar))
}

pub(super) struct HeaderPosition {
    pub index: usize,
    pub first: bool,
    pub last: bool,
    pub split_visible: bool,
    pub width: f32,
    pub right: f32,
    pub bottom: f32,
}

#[cfg(test)]
mod tests {
    use image::GenericImageView;
    use ui::{
        AppContext, Application, Bounds, Entity, HeadlessPlatform, Render, WindowBounds,
        WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState, register_desktop_fonts,
        split_view::{DesktopRoute, DocViewMode},
    };

    fn relative_luminance([r, g, b, _]: [u8; 4]) -> f32 {
        let linear = |channel: u8| {
            let channel = f32::from(channel) / 255.0;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    struct TestHeader(Entity<DesktopShellView>, f32);

    impl Render for TestHeader {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.update(cx, |shell, cx| {
                render_detail_header(
                    shell,
                    HeaderPosition {
                        index: 0,
                        first: true,
                        last: true,
                        split_visible: false,
                        width: self.1,
                        right: self.1,
                        bottom: HEADER_HEIGHT,
                    },
                    crate::palette_for(ThemeMode::Light),
                    cx,
                )
                .0
            })
        }
    }

    fn render_header(state: DesktopAppState, width: u32) -> ui::FrameSnapshot {
        let platform = HeadlessPlatform::new(width, 80, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let header = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                let shell = cx.new(|cx| DesktopShellView::new(state, cx));
                cx.new(|_| TestHeader(shell, width as f32))
            })
            .unwrap()
        });
        platform.windows().pop().unwrap().request_frame();
        app.update(|cx| {
            header
                .update(cx, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        })
    }

    #[test]
    fn document_header_orders_actions_around_the_spacer() {
        for (mode, width, controls) in [
            (
                DocViewMode::Page,
                640,
                &["favorite", "doc_info", "more", "share", "inspector_toggle"][..],
            ),
            (
                DocViewMode::Edgeless,
                640,
                &[
                    "favorite",
                    "doc_info",
                    "more",
                    "present",
                    "share",
                    "inspector_toggle",
                ][..],
            ),
            (
                DocViewMode::Edgeless,
                499,
                &[
                    "favorite",
                    "doc_info",
                    "more",
                    "present",
                    "inspector_toggle",
                ][..],
            ),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.navigate_active_pane(DesktopRoute::Doc("doc-board".into()));
            state.split.active_mut().set_mode(mode);
            let frame = render_header(state, width);
            let title = frame.elements["desktop.topbar.title"].bounds;
            let mut right = title.x + title.width;
            for control in controls {
                let button = &frame.elements[&format!("desktop.topbar.{control}")];
                assert!(button.interactive, "{control}");
                assert!(button.bounds.x >= right, "{control}");
                right = button.bounds.x + button.bounds.width;
            }
            assert!(right <= width as f32);
            if width < 500 {
                assert!(!frame.elements.contains_key("desktop.topbar.share"));
            }
        }
    }

    #[test]
    fn present_requires_edgeless_and_at_least_400_pixels_in_the_pane() {
        for (mode, width, trashed, visible) in [
            (DocViewMode::Page, 1280, false, false),
            (DocViewMode::Edgeless, 399, false, false),
            (DocViewMode::Edgeless, 400, false, true),
            (DocViewMode::Edgeless, 1280, false, true),
            (DocViewMode::Edgeless, 1280, true, true),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.navigate_active_pane(DesktopRoute::Doc("doc-board".into()));
            state.split.active_mut().set_mode(mode);
            if trashed {
                assert!(state.store.trash_doc("doc-board", 1_000));
            }
            let frame = render_header(state, width);
            assert_eq!(
                frame.elements.contains_key("desktop.topbar.present"),
                visible
            );
            if visible {
                let present = &frame.elements["desktop.topbar.present"];
                assert_eq!((present.bounds.width, present.bounds.height), (24.0, 24.0));
                assert!(present.interactive);
            }
        }
    }

    #[test]
    fn trashed_journal_uses_the_normal_document_header() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::Doc("doc-journal-today".into()));
        assert!(state.store.trash_doc("doc-journal-today", 1_000));
        let frame = render_header(state, 640);
        assert!(frame.elements.contains_key("desktop.topbar.doc_info"));
        assert!(!frame.elements.contains_key("desktop.topbar.journal_week"));
        assert!(!frame.elements.contains_key("desktop.topbar.today"));
    }

    #[test]
    fn non_document_topbar_titles_have_contrast_in_dark_theme() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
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
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Dark, "2026-12-02");
                        state.web_chrome = true;
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().pop().expect("headless window");

        for route in [DesktopRoute::Trash, DesktopRoute::AllDocs] {
            app.update(|cx| {
                shell
                    .update(cx, |view, _, cx| {
                        view.state.navigate_active_pane(route.clone());
                        cx.notify();
                    })
                    .expect("navigate to route");
            });
            window.request_frame();
            platform.run_until_parked();

            app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        let header =
                            window.frame_snapshot().elements["desktop.workbench.topbar"].bounds;
                        assert_eq!(header.y, 0.0);
                        let sidebar_width = header.x as u32;
                        assert!(sidebar_width > 0);
                        let frame = window.render_to_image().expect("offscreen frame");
                        assert_eq!(frame.dimensions(), (1280, 800));

                        // Sample the canvas to the right of the title and, on `AllDocs`, of the
                        // `Docs`, `Collections`, and `Tags` navigation.
                        let background =
                            relative_luminance(frame.get_pixel(sidebar_width + 240, 26).0);
                        let title_pixels = frame.view(sidebar_width + 12, 12, 148, 28);
                        let bright_pixels = title_pixels
                            .pixels()
                            .filter(|(_, _, pixel)| {
                                (relative_luminance(pixel.0) + 0.05) / (background + 0.05) >= 4.5
                            })
                            .count();
                        assert!(
                            bright_pixels >= 20,
                            "{route:?} title has only {bright_pixels} pixels with 4.5:1 contrast"
                        );
                    })
                    .expect("read topbar frame");
            });
        }
    }

    #[test]
    fn template_badge_appears_when_doc_is_marked_template() {
        let mut plain = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        plain.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        let without_badge = render_header(plain, 640);
        assert!(
            !without_badge
                .elements
                .contains_key("desktop.topbar.template_badge")
        );

        let mut marked = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        assert!(marked.store.set_doc_is_template("doc-arch", true));
        marked.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        let with_badge = render_header(marked, 640);
        assert!(
            with_badge
                .elements
                .contains_key("desktop.topbar.template_badge")
        );

        let mut journal = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        assert!(journal.store.set_doc_is_template("doc-journal-today", true));
        journal.navigate_active_pane(DesktopRoute::Doc("doc-journal-today".into()));
        let narrow_journal = render_header(journal, 380);
        assert!(
            !narrow_journal
                .elements
                .contains_key("desktop.topbar.template_badge")
        );

        let mut open_sidebar = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        open_sidebar.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        open_sidebar.inspector_tab = Some(crate::DocInspectorTab::Info);
        let frame_with_sidebar = render_header(open_sidebar, 640);
        assert!(
            !frame_with_sidebar
                .elements
                .contains_key("desktop.topbar.inspector_toggle"),
            "topbar must hide duplicate inspector_toggle while right sidebar is open"
        );

        if let Some(dir) =
            std::env::var_os("AFFINE_SETTINGS_EVIDENCE").map(std::path::PathBuf::from)
        {
            std::fs::create_dir_all(&dir).expect("evidence folder");
            for (name, theme) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
                let platform = HeadlessPlatform::new(1280, 800, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
                let shell = app.update(|cx| {
                    register_desktop_fonts(cx).expect("desktop fonts");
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
                                let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
                                state.store.set_doc_is_template("doc-arch", true);
                                state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
                                DesktopShellView::new(state, cx)
                            })
                        },
                    )
                    .expect("desktop window")
                });
                let window = platform.windows().pop().expect("headless window");
                window.request_frame();
                platform.run_until_parked();
                app.update(|cx| {
                    shell
                        .update(cx, |_, window, _| {
                            assert!(
                                window
                                    .frame_snapshot()
                                    .elements
                                    .contains_key("desktop.topbar.template_badge")
                            );
                            window
                                .render_to_image()
                                .expect("offscreen topbar render")
                                .save(dir.join(format!("topbar-template-{name}.png")))
                                .expect("save topbar png");
                        })
                        .expect("capture topbar");
                });
            }
        }
    }

    #[test]
    fn hovering_topbar_doc_info_lock_toggle_and_sidebar_new_page_shows_tooltips() {
        use std::time::Duration;

        use ui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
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
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
                        state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("desktop window")
        });
        let headless = platform.windows().pop().expect("headless window");
        headless.request_frame();
        platform.run_until_parked();

        let hover_target = |target_id: &str| {
            let pos = app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        let b = window.frame_snapshot().elements[target_id].bounds;
                        point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
                    })
                    .unwrap()
            });
            headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: pos,
                pressed_button: None,
                modifiers: Default::default(),
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(900));
            platform.run_until_parked();
            headless.request_frame();
            pos
        };

        let assert_tooltip = |target_id: &str, tooltip_id: &str, expected: &str| {
            app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let target = frame.elements[target_id].bounds;
                        let tip = frame
                            .elements
                            .get(tooltip_id)
                            .unwrap_or_else(|| panic!("missing tooltip {tooltip_id}"));
                        assert_eq!(tip.text.as_deref(), Some(expected), "{tooltip_id}");
                        let tb = tip.bounds;
                        assert!(
                            tb.x >= -0.5
                                && tb.y >= -0.5
                                && tb.x + tb.width <= 1280.5
                                && tb.y + tb.height <= 800.5,
                            "{tooltip_id} clipped outside viewport: {tb:?}"
                        );
                        let overlaps = tb.x < target.x + target.width
                            && tb.x + tb.width > target.x
                            && tb.y < target.y + target.height
                            && tb.y + tb.height > target.y;
                        assert!(
                            !overlaps,
                            "{tooltip_id} {tb:?} must not overlap {target_id} {target:?}"
                        );
                        let gap_below = tb.y - (target.y + target.height);
                        let gap_above = target.y - (tb.y + tb.height);
                        assert!(
                            gap_below >= 4.0 || gap_above >= 4.0,
                            "{tooltip_id} must sit >= 4px outside {target_id}: tip={tb:?}, target={target:?}"
                        );
                    })
                    .unwrap();
            });
        };

        let click_at = |pos| {
            headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }));
            headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Default::default(),
                click_count: 1,
            }));
            platform.run_until_parked();
            headless.request_frame();
        };

        // 1. Topbar `doc_info` -> "View Info"
        hover_target("desktop.topbar.doc_info");
        assert_tooltip(
            "desktop.topbar.doc_info",
            "desktop.topbar.doc_info.tooltip",
            "View Info",
        );

        // 2. Topbar `lock_toggle` (unlocked) -> "Editing"
        let lock_pos = hover_target("desktop.topbar.lock_toggle");
        assert_tooltip(
            "desktop.topbar.lock_toggle",
            "desktop.topbar.lock_toggle.tooltip",
            "Editing",
        );

        // Rapid bidirectional clicks within 100ms without moving the pointer must never
        // surface the stale pre-click tooltip text.
        click_at(lock_pos);
        platform.advance_clock(Duration::from_millis(100));
        platform.run_until_parked();
        headless.request_frame();
        platform.advance_clock(Duration::from_millis(900));
        platform.run_until_parked();
        headless.request_frame();
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    if let Some(tip) = window
                        .frame_snapshot()
                        .elements
                        .get("desktop.topbar.lock_toggle.tooltip")
                    {
                        assert_ne!(
                            tip.text.as_deref(),
                            Some("Editing"),
                            "stale Editing tooltip must not surface after locking"
                        );
                    }
                })
                .unwrap();
        });
        let locked_pos = hover_target("desktop.topbar.lock_toggle");
        assert_tooltip(
            "desktop.topbar.lock_toggle",
            "desktop.topbar.lock_toggle.tooltip",
            "Read only",
        );

        // Rapidly unlock within 100ms without moving the pointer away: no stale "Read only"
        // tooltip may appear, and hovering the unlocked control shows "Editing".
        click_at(locked_pos);
        platform.advance_clock(Duration::from_millis(100));
        platform.run_until_parked();
        headless.request_frame();
        platform.advance_clock(Duration::from_millis(900));
        platform.run_until_parked();
        headless.request_frame();
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    if let Some(tip) = window
                        .frame_snapshot()
                        .elements
                        .get("desktop.topbar.lock_toggle.tooltip")
                    {
                        assert_ne!(
                            tip.text.as_deref(),
                            Some("Read only"),
                            "stale Read only tooltip must not surface after unlocking"
                        );
                    }
                })
                .unwrap();
        });
        hover_target("desktop.topbar.lock_toggle");
        assert_tooltip(
            "desktop.topbar.lock_toggle",
            "desktop.topbar.lock_toggle.tooltip",
            "Editing",
        );

        // Also verify clicking while a hover timer is still in flight (100ms after hover enter)
        // never fires the pre-click tooltip once the full delay elapses.
        hover_target("desktop.topbar.favorite");
        let fresh_lock_pos = app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    let b = window.frame_snapshot().elements["desktop.topbar.lock_toggle"].bounds;
                    point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
                })
                .unwrap()
        });
        headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: fresh_lock_pos,
            pressed_button: None,
            modifiers: Default::default(),
        }));
        platform.run_until_parked();
        platform.advance_clock(Duration::from_millis(100));
        platform.run_until_parked();
        click_at(fresh_lock_pos);
        platform.advance_clock(Duration::from_millis(900));
        platform.run_until_parked();
        headless.request_frame();
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    if let Some(tip) = window
                        .frame_snapshot()
                        .elements
                        .get("desktop.topbar.lock_toggle.tooltip")
                    {
                        assert_ne!(
                            tip.text.as_deref(),
                            Some("Editing"),
                            "in-flight hover timer must not fire stale Editing tooltip after lock"
                        );
                    }
                })
                .unwrap();
        });

        // 3. Sidebar `+` (`new_page`) -> "New doc"
        hover_target("desktop.sidebar.new_page");
        assert_tooltip(
            "desktop.sidebar.new_page",
            "desktop.sidebar.new_page.tooltip",
            "New doc",
        );

        // 4. Moving the pointer away onto `favorite` dismisses all three tooltips.
        hover_target("desktop.topbar.favorite");
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    let frame = window.frame_snapshot();
                    assert!(
                        !frame
                            .elements
                            .contains_key("desktop.topbar.doc_info.tooltip")
                    );
                    assert!(
                        !frame
                            .elements
                            .contains_key("desktop.topbar.lock_toggle.tooltip")
                    );
                    assert!(
                        !frame
                            .elements
                            .contains_key("desktop.sidebar.new_page.tooltip")
                    );
                })
                .unwrap();
        });
    }
}
