//! Regression tests for `render_anchored_panel` upward clamping, vertical scrolling,
//! top-chrome preservation, focus restoration, and unclipped outer popover shadows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use blocksuite_editor::overlays::{ActiveSelection, OverlayEvent, find_parent};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{
    AnyWindowHandle, Keystroke, Modifiers, PlatformInput, Render, ScrollDelta, ScrollEvent,
    TouchPhase, point, prelude::*, px,
};
use ui_tokens::{ThemeMode, icons};

use super::*;
use crate::{
    DesktopAppState, WindowContributions,
    editor_host::tests::open_test_shell,
    workbench::{APP_TABS_HEIGHT, HEADER_HEIGHT},
};

const PANEL_GAP: f32 = 8.0;
const PANEL_MARGIN: f32 = 16.0;
const TALL_PANEL_H: f32 = 640.0;
const SHORT_PANEL_H: f32 = 140.0;

thread_local! {
    static RECORDED_ANCHOR: RefCell<Option<ui::Bounds<ui::Pixels>>> = const { RefCell::new(None) };
    static PANEL_THEME: Cell<ThemeMode> = const { Cell::new(ThemeMode::Light) };
    static PANEL_SHORT: Cell<bool> = const { Cell::new(false) };
    static LAST_ITEM_CLICKS: Cell<usize> = const { Cell::new(0) };
}

struct TestActionPanel {
    theme: ThemeMode,
    short: bool,
}

impl Render for TestActionPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = crate::palette_for(self.theme);
        let height = if self.short {
            SHORT_PANEL_H
        } else {
            TALL_PANEL_H
        };
        let row_count: usize = if self.short { 2 } else { 16 };
        let mut panel = ui::div()
            .w(px(320.0))
            .h(px(height))
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.accent)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(self.theme, "--affine-popover-shadow"))
            .child(
                ui::div()
                    .text_size(px(13.0))
                    .text_color(palette.accent)
                    .child("Anchored Action Panel"),
            );
        for row in 1..=row_count {
            let mut item = ui::div()
                .id(("contrib-action-item", row))
                .h(px(28.0))
                .flex_shrink(0.0)
                .px(px(8.0))
                .rounded(px(6.0))
                .bg(palette.bg_surface)
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .child(format!("Action item {row}"));
            if row == 16 {
                item = item
                    .snapshot(
                        ui::snap_id!("contrib.tall_panel.item.16"),
                        Some(ui::snap_id!("desktop.anchored_panel")),
                    )
                    .cursor_pointer()
                    .on_click(|_, _, _| {
                        LAST_ITEM_CLICKS.with(|count| count.set(count.get() + 1));
                    });
            }
            panel = panel.child(item);
        }
        panel
    }
}

fn configure_panel_action(slots: &mut WindowContributions<'_>) {
    slots.add_editor_action(EditorAction {
        action: HostAction {
            id: "contrib.tall_panel",
            label: "Tall Panel",
            description: "Open a test anchored panel.",
            group: "Test",
            icon: icons::INFORMATION.name,
            keywords: &["tall"],
            ..HostAction::default()
        },
        format_toolbar: false,
        slash_menu: false,
        empty_paragraph: true,
        edgeless_selection: false,
        code_block_toolbar: false,
        image_block_toolbar: false,
        visible: None,
        run: Rc::new(|event, cx| {
            RECORDED_ANCHOR.with(|cell| *cell.borrow_mut() = Some(event.anchor));
            let theme = PANEL_THEME.with(Cell::get);
            let short = PANEL_SHORT.with(Cell::get);
            Some(cx.new(|_| TestActionPanel { theme, short }).into())
        }),
    });
}

fn mount_panel_scene(
    theme: ThemeMode,
    web_chrome: bool,
    filler_count: usize,
) -> (
    Rc<ui::HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<DesktopShellView>,
    ui::HeadlessWindow,
    Entity<PlaygroundView>,
) {
    RECORDED_ANCHOR.with(|cell| *cell.borrow_mut() = None);
    let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
    state.web_chrome = web_chrome;
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
    let frame = || {
        app.update(|cx| handle.update(cx, |_, _, cx| cx.notify()).unwrap());
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();
    };
    frame();

    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| shell.configure(configure_panel_action))
            .unwrap();
    });
    frame();

    let editors = app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                ShellEditors::new(cx.weak_entity(), shell.contributions.live.clone())
            })
            .unwrap()
    });
    let editor_handle = app.update(|cx| editors.active(cx)).unwrap();
    app.update(|cx| {
        editor_handle
            .edit_page(cx, |page| {
                let snapshot = page.read_page_snapshot()?;
                let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
                let mut insert_at = slot as u64 + 1;
                for idx in 0..filler_count {
                    page.add_block(
                        &format!("filler-{idx}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("Filler paragraph {idx}"),
                        },
                        Some(&parent.id),
                        Some(insert_at),
                        0,
                    )?;
                    insert_at += 1;
                }
                page.add_block(
                    "p-target-empty",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&parent.id),
                    Some(insert_at),
                    0,
                )?;
                Ok(())
            })
            .unwrap();
    });
    frame();

    let p1_center = app.update(|cx| {
        handle
            .update(cx, |_, win, _| {
                let b = win.frame_snapshot().elements["page.block.p-1"].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
            .unwrap()
    });
    window.simulate_click(p1_center);
    frame();

    let editor = app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                let pane = shell.state.split.active().id;
                shell.editor_host().pane_entity(pane).unwrap()
            })
            .unwrap()
    });
    app.update(|cx| {
        handle
            .update(cx, |_, win, cx| {
                editor.update(cx, |view, cx| {
                    view.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection {
                            block_id: "p-target-empty".into(),
                            start_utf16: 0,
                            end_utf16: 0,
                        })),
                        win,
                        cx,
                    );
                });
            })
            .unwrap();
    });
    frame();

    (platform, app, handle, window, editor)
}

#[test]
fn anchored_panel_upward_clamp_scrolls_clicks_last_item_and_preserves_topbar() {
    PANEL_SHORT.with(|cell| cell.set(false));
    for (theme, theme_tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        PANEL_THEME.with(|cell| cell.set(theme));
        for (web_chrome, expected_chrome_top) in [
            (false, APP_TABS_HEIGHT + HEADER_HEIGHT),
            (true, HEADER_HEIGHT),
        ] {
            LAST_ITEM_CLICKS.with(|cell| cell.set(0));
            let (platform, app, handle, window, editor) = mount_panel_scene(theme, web_chrome, 6);
            let frame = || {
                app.update(|cx| handle.update(cx, |_, _, cx| cx.notify()).unwrap());
                window.request_frame();
                platform.run_until_parked();
                window.request_frame();
            };

            let baseline_image = app.update(|cx| {
                handle
                    .update(cx, |_, win, _| win.render_to_image().unwrap())
                    .unwrap()
            });

            let send_key = |key: &'static str| {
                app.update(|cx| {
                    AnyWindowHandle::from(handle)
                        .update(cx, |_, win, cx| {
                            win.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                        })
                        .unwrap();
                });
                frame();
            };

            // Open anchored panel with unmodified Space on empty paragraph.
            send_key("space");

            let anchor = RECORDED_ANCHOR
                .with(|cell| *cell.borrow())
                .expect("editor action should record anchor");
            let anchor_top = f32::from(anchor.origin.y);
            let anchor_bottom = anchor_top + f32::from(anchor.size.height);
            let safe_top = expected_chrome_top + PANEL_MARGIN;
            let expected_max_h = (anchor_top - PANEL_GAP - safe_top).max(0.0);
            assert!(
                anchor_top - PANEL_GAP - safe_top
                    > (800.0 - PANEL_MARGIN) - (anchor_bottom + PANEL_GAP),
                "{theme_tag} web_chrome={web_chrome}: expected lower-middle anchor for upward placement, got anchor={anchor:?}"
            );

            let (panel_bounds, image) = app.update(|cx| {
                handle
                    .update(cx, |_, win, _| {
                        let bounds = win.frame_snapshot().elements["desktop.anchored_panel"].bounds;
                        let image = win.render_to_image().unwrap();
                        (bounds, image)
                    })
                    .unwrap()
            });

            if !web_chrome && let Some(dir) = std::env::var_os("ANCHORED_PANEL_EVIDENCE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                image
                    .save(dir.join(format!("anchored-panel-{theme_tag}.png")))
                    .unwrap();
            }

            assert!(
                panel_bounds.y >= safe_top - 0.5,
                "{theme_tag} web_chrome={web_chrome}: panel top {} crossed safe_top {safe_top}",
                panel_bounds.y
            );
            assert!(
                panel_bounds.height <= expected_max_h + 0.5,
                "{theme_tag} web_chrome={web_chrome}: panel height {} exceeded max_h {expected_max_h}",
                panel_bounds.height
            );
            assert!(
                panel_bounds.height < TALL_PANEL_H - 40.0,
                "{theme_tag} web_chrome={web_chrome}: expected panel height {} to be clamped well below intrinsic {TALL_PANEL_H}",
                panel_bounds.height
            );
            assert!(
                panel_bounds.bottom() <= anchor_top - PANEL_GAP + 0.5,
                "{theme_tag} web_chrome={web_chrome}: panel bottom {} overlapped anchor_top {anchor_top}",
                panel_bounds.bottom()
            );

            let chrome_changed_pixels = (0..expected_chrome_top.floor() as u32)
                .flat_map(|y| (0..image.width()).map(move |x| (x, y)))
                .filter(|&(x, y)| image.get_pixel(x, y) != baseline_image.get_pixel(x, y))
                .count();
            assert_eq!(
                chrome_changed_pixels, 0,
                "{theme_tag} web_chrome={web_chrome}: anchored panel altered {chrome_changed_pixels} top-chrome pixels"
            );

            // Scroll the clamped panel down with a real wheel event and click Action item 16.
            let panel_center = point(
                px(panel_bounds.x + panel_bounds.width * 0.5),
                px(panel_bounds.y + panel_bounds.height * 0.5),
            );
            window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: panel_center,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-400.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
            frame();

            let item16_bounds = app.update(|cx| {
                handle
                    .update(cx, |_, win, _| {
                        win.frame_snapshot().elements["contrib.tall_panel.item.16"].bounds
                    })
                    .unwrap()
            });
            assert!(
                item16_bounds.y >= panel_bounds.y - 0.5
                    && item16_bounds.bottom() <= panel_bounds.bottom() + 0.5,
                "{theme_tag} web_chrome={web_chrome}: scrolled Action item 16 ({item16_bounds:?}) must sit inside panel ({panel_bounds:?})"
            );

            if !web_chrome && let Some(dir) = std::env::var_os("ANCHORED_PANEL_EVIDENCE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                let scrolled = app.update(|cx| {
                    handle
                        .update(cx, |_, win, _| win.render_to_image().unwrap())
                        .unwrap()
                });
                scrolled
                    .save(dir.join(format!("anchored-panel-scrolled-{theme_tag}.png")))
                    .unwrap();
            }

            window.simulate_click(point(
                px(item16_bounds.x + item16_bounds.width * 0.5),
                px(item16_bounds.y + item16_bounds.height * 0.5),
            ));
            frame();
            assert_eq!(
                LAST_ITEM_CLICKS.with(Cell::get),
                1,
                "{theme_tag} web_chrome={web_chrome}: clicking scrolled Action item 16 must fire its click handler"
            );

            // Escape closes the panel and returns focus to the editor.
            send_key("escape");
            let (panel_still_open, editor_focused) = app.update(|cx| {
                handle
                    .update(cx, |_, win, cx| {
                        let open = win
                            .frame_snapshot()
                            .elements
                            .contains_key("desktop.anchored_panel");
                        let focused = editor.read(cx).editor_input_is_focused(win);
                        (open, focused)
                    })
                    .unwrap()
            });
            assert!(
                !panel_still_open,
                "{theme_tag} web_chrome={web_chrome}: Escape must close anchored panel"
            );
            assert!(
                editor_focused,
                "{theme_tag} web_chrome={web_chrome}: Escape must restore focus to editor"
            );

            // Re-open the panel and verify the topbar favorite button remains clickable.
            send_key("space");
            let (fav_before, fav_center) = app.update(|cx| {
                handle
                    .update(cx, |shell, win, _| {
                        let doc_id = shell
                            .state
                            .split
                            .active()
                            .active_tab()
                            .route
                            .doc_id()
                            .unwrap()
                            .to_owned();
                        let fav = shell.state.store.is_favorite(&FavoriteRef {
                            kind: FavoriteKind::Doc,
                            id: doc_id,
                        });
                        let b = win.frame_snapshot().elements["desktop.topbar.favorite"].bounds;
                        (
                            fav,
                            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)),
                        )
                    })
                    .unwrap()
            });
            window.simulate_click(fav_center);
            frame();
            let fav_after = app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        let doc_id = shell
                            .state
                            .split
                            .active()
                            .active_tab()
                            .route
                            .doc_id()
                            .unwrap()
                            .to_owned();
                        shell.state.store.is_favorite(&FavoriteRef {
                            kind: FavoriteKind::Doc,
                            id: doc_id,
                        })
                    })
                    .unwrap()
            });
            assert_ne!(
                fav_before, fav_after,
                "{theme_tag} web_chrome={web_chrome}: topbar favorite button must stay clickable while anchored panel is open"
            );
        }
    }
}

#[test]
fn anchored_panel_unclamped_preserves_outer_popover_shadow() {
    PANEL_SHORT.with(|cell| cell.set(true));
    for (theme, theme_tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        PANEL_THEME.with(|cell| cell.set(theme));
        let (platform, app, handle, window, _) = mount_panel_scene(theme, false, 6);
        let frame = || {
            app.update(|cx| handle.update(cx, |_, _, cx| cx.notify()).unwrap());
            window.request_frame();
            platform.run_until_parked();
            window.request_frame();
        };

        let baseline_image = app.update(|cx| {
            handle
                .update(cx, |_, win, _| win.render_to_image().unwrap())
                .unwrap()
        });

        app.update(|cx| {
            AnyWindowHandle::from(handle)
                .update(cx, |_, win, cx| {
                    win.dispatch_keystroke(Keystroke::parse("space").unwrap(), cx);
                })
                .unwrap();
        });
        frame();

        let (panel_bounds, image) = app.update(|cx| {
            handle
                .update(cx, |_, win, _| {
                    let bounds = win.frame_snapshot().elements["desktop.anchored_panel"].bounds;
                    let image = win.render_to_image().unwrap();
                    (bounds, image)
                })
                .unwrap()
        });
        assert!(
            (panel_bounds.height - SHORT_PANEL_H).abs() <= 1.0,
            "{theme_tag}: short panel should render unclamped at {SHORT_PANEL_H}, got {}",
            panel_bounds.height
        );

        let left_band = ((panel_bounds.x.floor() as u32).saturating_sub(10)
            ..(panel_bounds.x.floor() as u32).saturating_sub(2))
            .flat_map(|x| {
                (panel_bounds.y.ceil() as u32..panel_bounds.bottom().floor() as u32)
                    .map(move |y| (x, y))
            })
            .filter(|&(x, y)| image.get_pixel(x, y) != baseline_image.get_pixel(x, y))
            .count();
        let right_band = ((panel_bounds.right().ceil() as u32 + 2)
            ..(panel_bounds.right().ceil() as u32 + 10).min(image.width()))
            .flat_map(|x| {
                (panel_bounds.y.ceil() as u32..panel_bounds.bottom().floor() as u32)
                    .map(move |y| (x, y))
            })
            .filter(|&(x, y)| image.get_pixel(x, y) != baseline_image.get_pixel(x, y))
            .count();
        let bottom_band = (panel_bounds.x.ceil() as u32..panel_bounds.right().floor() as u32)
            .flat_map(|x| {
                ((panel_bounds.bottom().ceil() as u32 + 2)
                    ..(panel_bounds.bottom().ceil() as u32 + 12).min(image.height()))
                    .map(move |y| (x, y))
            })
            .filter(|&(x, y)| image.get_pixel(x, y) != baseline_image.get_pixel(x, y))
            .count();
        assert!(
            left_band > 0 && right_band > 0 && bottom_band > 0,
            "{theme_tag}: unclamped panel outer shadow was clipped (left={left_band}, right={right_band}, bottom={bottom_band})"
        );
    }
}
