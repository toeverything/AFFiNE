use affine_store::directory::DocMode;
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{
    AppContext, Application, Bounds, HeadlessPlatform, MouseMoveEvent, PlatformInput, Rgba,
    ScrollDelta, ScrollEvent, WindowBounds, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::Shell;
use crate::{
    DesktopAppState, DesktopShellView, DocInspectorTab, palette_for, register_desktop_fonts,
    theme_color, theme_tokens_for,
};

fn add_headings(state: &mut DesktopAppState, doc: &str, prefix: &str, count: usize) -> Vec<String> {
    let entry = state.store.docs.get_mut(doc).unwrap();
    let note_id = entry.note_id.clone();
    let ids: Vec<String> = (0..count).map(|i| format!("{prefix}-{i:04}")).collect();
    entry
        .try_session_mut()
        .unwrap()
        .structural_edit(100, |page| {
            for (i, id) in ids.iter().enumerate() {
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: if i % 4 == 0 {
                            ParagraphType::H1
                        } else {
                            ParagraphType::H2
                        },
                        text: format!("Heading {i:04}"),
                    },
                    Some(&note_id),
                    None,
                    101 + i as u64,
                )?;
            }
            Ok(())
        })
        .unwrap();
    {
        let snap = entry
            .try_session()
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        entry.set_snapshot(snap);
    }
    entry.revision = entry.try_session_mut().unwrap().revision();
    ids
}

fn scroll_inspector(shell: &Shell, delta_y: f32) {
    shell.scroll(1160.0, 400.0, delta_y);
    shell.window.request_frame();
}

#[test]
fn inspector_outline_virtualizes_1024_headings_with_38px_stride_and_handles_resize_and_mutations() {
    const MAX_MOUNTED_ROWS: usize = 42;
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let handle = app.update(|cx| {
        register_desktop_fonts(cx).unwrap();
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc = state
            .store
            .create_doc("Large Outline", DocMode::Page, None, 50);
        let _ids = add_headings(&mut state, &doc, "h", 1024);
        state.open_doc_in_active_pane(&doc);
        state.inspector_tab = Some(DocInspectorTab::Outline);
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
        .unwrap()
    });
    let win = platform.windows().into_iter().next().unwrap();
    let settle = || {
        win.request_frame();
        platform.run_until_parked();
        win.request_frame();
    };
    let scroll_outline = |delta_y: f32| {
        win.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(1160.0), px(400.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(delta_y))),
            modifiers: ui::Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        settle();
    };
    let doc = app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .unwrap()
                    .to_owned()
            })
            .unwrap()
    });
    let ids: Vec<String> = (0..1024).map(|i| format!("h-{i:04}")).collect();
    let mounted = || -> Vec<(String, ui::SnapshotRect)> {
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let mut items: Vec<_> = window
                        .frame_snapshot()
                        .elements
                        .iter()
                        .filter_map(|(id, el)| {
                            id.strip_prefix("desktop.inspector.heading.")
                                .map(|block_id| (block_id.to_owned(), el.bounds))
                        })
                        .collect();
                    items.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
                    items
                })
                .unwrap()
        })
    };
    let contains = |id: &str| -> bool {
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements.contains_key(id)
                })
                .unwrap()
        })
    };
    let elem_bounds = |id: &str| -> ui::SnapshotRect {
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements[id].bounds
                })
                .unwrap()
        })
    };

    settle();

    // Top: bounded mount count and exact 38 px stride (28 px row + 10 px gap).
    let top_mounted = mounted();
    assert!(
        !top_mounted.is_empty() && top_mounted.len() <= MAX_MOUNTED_ROWS,
        "mounted {} headings at top",
        top_mounted.len()
    );
    assert_eq!(top_mounted[0].0, ids[0]);
    assert_eq!(top_mounted[1].0, ids[1]);
    assert!((top_mounted[0].1.height - 28.0).abs() < 0.01);
    assert!((top_mounted[1].1.y - top_mounted[0].1.y - 38.0).abs() < 0.01);
    assert!(!contains(&format!(
        "desktop.inspector.heading.{}",
        ids[512]
    )));
    assert!(!contains(&format!(
        "desktop.inspector.heading.{}",
        ids[1023]
    )));
    assert!(!contains("desktop.inspector.outline.empty"));

    // Middle: top and bottom are unmounted; middle slice maintains exact 38 px stride.
    scroll_outline(-19_000.0);
    let mid_mounted = mounted();
    assert!(
        !mid_mounted.is_empty() && mid_mounted.len() <= MAX_MOUNTED_ROWS,
        "mounted {} headings at middle",
        mid_mounted.len()
    );
    assert!(!contains(&format!("desktop.inspector.heading.{}", ids[0])));
    assert!(!contains(&format!(
        "desktop.inspector.heading.{}",
        ids[1023]
    )));
    assert!((mid_mounted[1].1.y - mid_mounted[0].1.y - 38.0).abs() < 0.01);

    // Bottom: scroll to end, verify last heading mounted in bounds, and click to navigate.
    scroll_outline(-1_000_000.0);
    let bottom_mounted = mounted();
    assert!(
        !bottom_mounted.is_empty() && bottom_mounted.len() <= MAX_MOUNTED_ROWS,
        "mounted {} headings at bottom",
        bottom_mounted.len()
    );
    assert!(!contains(&format!("desktop.inspector.heading.{}", ids[0])));
    let last_id = &ids[1023];
    let last_bounds = elem_bounds(&format!("desktop.inspector.heading.{last_id}"));
    assert!(last_bounds.y + last_bounds.height <= 800.5);
    win.simulate_click(point(
        px(last_bounds.x + last_bounds.width / 2.0),
        px(last_bounds.y + last_bounds.height / 2.0),
    ));
    settle();
    assert!(contains(&format!("page.block.{last_id}")));

    // Window resize while scrolled at bottom: shrinks then expands cleanly without gaps or overflow.
    for (height, max_rows) in [(460.0_f32, 32_usize), (900.0_f32, 46_usize)] {
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.resize(size(px(1280.0), px(height)));
                })
                .unwrap()
        });
        settle();
        scroll_outline(-1_000_000.0);
        let resized = mounted();
        assert!(
            !resized.is_empty() && resized.len() <= max_rows,
            "mounted {} at height {height}",
            resized.len()
        );
        let b = elem_bounds(&format!("desktop.inspector.heading.{last_id}"));
        assert!(b.y + b.height <= height + 0.5);
    }
    app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                window.resize(size(px(1280.0), px(800.0)));
            })
            .unwrap()
    });
    settle();
    scroll_outline(-1_000_000.0);

    // Delete 900 headings -> clamps cleanly and mounts new tail heading.
    app.update(|cx| {
        handle
            .update(cx, |shell_view, _, cx| {
                let entry = shell_view.state.store.docs.get_mut(&doc).unwrap();
                let note_id = entry.note_id.clone();
                entry
                    .try_session_mut()
                    .unwrap()
                    .structural_edit(2000, |page| {
                        for id in &ids[124..] {
                            page.delete_block_subtree(&note_id, id, 2001)?;
                        }
                        Ok(())
                    })
                    .unwrap();
                {
                    let snap = entry
                        .try_session()
                        .unwrap()
                        .read_page_snapshot_arc()
                        .unwrap();
                    entry.set_snapshot(snap);
                }
                entry.revision = entry.try_session_mut().unwrap().revision();
                cx.notify();
            })
            .unwrap()
    });
    settle();
    let clamped_mounted = mounted();
    assert!(!clamped_mounted.is_empty() && clamped_mounted.len() <= MAX_MOUNTED_ROWS);
    let new_tail = elem_bounds(&format!("desktop.inspector.heading.{}", ids[123]));
    assert!(new_tail.y + new_tail.height <= 800.5);
    assert!(!contains(&format!("desktop.inspector.heading.{last_id}")));

    // Add a heading -> scrolling to bottom reveals it immediately.
    app.update(|cx| {
        handle
            .update(cx, |shell_view, _, cx| {
                let entry = shell_view.state.store.docs.get_mut(&doc).unwrap();
                let note_id = entry.note_id.clone();
                entry
                    .try_session_mut()
                    .unwrap()
                    .structural_edit(3000, |page| {
                        page.add_block(
                            "h-added",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::H1,
                                text: "Appended Heading".into(),
                            },
                            Some(&note_id),
                            None,
                            3001,
                        )?;
                        Ok(())
                    })
                    .unwrap();
                {
                    let snap = entry
                        .try_session()
                        .unwrap()
                        .read_page_snapshot_arc()
                        .unwrap();
                    entry.set_snapshot(snap);
                }
                entry.revision = entry.try_session_mut().unwrap().revision();
                cx.notify();
            })
            .unwrap()
    });
    settle();
    scroll_outline(-1_000_000.0);
    assert!(contains("desktop.inspector.heading.h-added"));

    // Delete all headings -> empty state placeholder renders cleanly.
    app.update(|cx| {
        handle
            .update(cx, |shell_view, _, cx| {
                let entry = shell_view.state.store.docs.get_mut(&doc).unwrap();
                let note_id = entry.note_id.clone();
                entry
                    .try_session_mut()
                    .unwrap()
                    .structural_edit(4000, |page| {
                        for id in &ids[..124] {
                            page.delete_block_subtree(&note_id, id, 4001)?;
                        }
                        page.delete_block_subtree(&note_id, "h-added", 4002)?;
                        Ok(())
                    })
                    .unwrap();
                {
                    let snap = entry
                        .try_session()
                        .unwrap()
                        .read_page_snapshot_arc()
                        .unwrap();
                    entry.set_snapshot(snap);
                }
                entry.revision = entry.try_session_mut().unwrap().revision();
                cx.notify();
            })
            .unwrap()
    });
    settle();
    assert!(mounted().is_empty());
    assert!(contains("desktop.inspector.outline.empty"));
}

#[test]
fn inspector_outline_keeps_independent_scroll_and_navigation_across_split_panes() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let doc_a = state.store.create_doc("Split A", DocMode::Page, None, 50);
    let ids_a = add_headings(&mut state, &doc_a, "a", 1024);
    let doc_b = state.store.create_doc("Split B", DocMode::Page, None, 60);
    let ids_b = add_headings(&mut state, &doc_b, "b", 30);

    state.open_doc_in_active_pane(&doc_a);
    state.open_split_edgeless_for_active_doc();
    state.open_doc_in_active_pane(&doc_b);
    state.split.focus_pane(0);
    state.inspector_tab = Some(DocInspectorTab::Outline);

    let shell = Shell::with_state(1280, state);
    shell.window.request_frame();
    scroll_inspector(&shell, -1_000_000.0);
    assert!(shell.contains(&format!("desktop.inspector.heading.{}", ids_a[1023])));
    assert!(!shell.contains(&format!("desktop.inspector.heading.{}", ids_a[0])));

    // Switching to pane 1 shows doc_b's outline at top without disturbing pane 0.
    shell.update(|shell_view, _, cx| {
        shell_view.state.split.focus_pane(1);
        cx.notify();
    });
    shell.window.request_frame();
    assert!(shell.contains(&format!("desktop.inspector.heading.{}", ids_b[0])));
    assert!(!shell.contains(&format!("desktop.inspector.heading.{}", ids_a[1023])));

    // Clicking a heading in pane 1 navigates only pane 1.
    shell.click(&format!("desktop.inspector.heading.{}", ids_b[5]));
    assert!(shell.contains(&format!("page.block.{}", ids_b[5])));

    // Switching back to pane 0 restores doc_a's bottom scroll state.
    shell.update(|shell_view, _, cx| {
        shell_view.state.split.focus_pane(0);
        cx.notify();
    });
    shell.window.request_frame();
    assert!(shell.contains(&format!("desktop.inspector.heading.{}", ids_a[1023])));
    assert!(!shell.contains(&format!("desktop.inspector.heading.{}", ids_a[0])));
}

#[test]
fn inspector_outline_empty_document_shows_web_placeholder_without_headings() {
    for mode in [DocMode::Page, DocMode::Edgeless] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc = state.store.create_doc("Empty", mode, None, 50);
        state.open_doc_in_active_pane(&doc);
        state.inspector_tab = Some(DocInspectorTab::Outline);

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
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
            .unwrap()
        });
        let win = platform.windows().into_iter().next().unwrap();
        win.request_frame();
        platform.run_until_parked();

        let text = app.update(|cx| {
            handle
                .update(cx, |shell_view, window, _| {
                    let els = &window.frame_snapshot().elements;
                    assert!(
                        els.contains_key("desktop.inspector.outline.empty"),
                        "missing empty placeholder for {mode:?}, inspector_tab={:?}, route={:?}, total_els={}, keys={:?}",
                        shell_view.state.inspector_tab,
                        shell_view.state.split.active().active_route(),
                        els.len(),
                        els.keys().collect::<Vec<_>>()
                    );
                    els["desktop.inspector.outline.empty"].text.clone()
                })
                .unwrap()
        });
        assert_eq!(
            text.as_deref(),
            Some("Use headings to create a table of contents.")
        );
    }
}

#[test]
fn inspector_tab_switcher_and_outline_rows_match_web_hover_and_active_tokens() {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let palette = palette_for(theme);
        let tokens = theme_tokens_for(theme);
        let track_bg = theme_color(
            tokens,
            "--affine-v2-switch-switchBackground-background",
            tokens.background_secondary,
        );
        let active_bg = theme_color(
            tokens,
            "--affine-v2-switch-buttonBackground-active",
            tokens.background_primary,
        );
        let switch_hover = theme_color(
            tokens,
            "--affine-v2-switch-buttonBackground-hover",
            tokens.hover,
        );

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.inspector_tab = Some(DocInspectorTab::Outline);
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
            .unwrap()
        });
        let win = platform.windows().into_iter().next().unwrap();
        win.request_frame();

        let pixel = |x: u32, y: u32| -> [u8; 4] {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.render_to_image().unwrap().get_pixel(x, y).0
                    })
                    .unwrap()
            })
        };
        let bounds = |id: &str| -> ui::SnapshotRect {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[id].bounds
                    })
                    .unwrap()
            })
        };
        let hover_at = |x: f32, y: f32| {
            win.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                ..Default::default()
            }));
            win.request_frame();
        };

        // 1. Active tab keeps switch_active_bg + shadow even when hovered.
        let active_tab = bounds("desktop.inspector.tab.outline");
        let ax = (active_tab.x + active_tab.width - 3.0) as u32;
        let ay = (active_tab.y + 4.0) as u32;
        hover_at(1278.0, 798.0);
        let active_idle = pixel(ax, ay);
        let expected_active = Rgba::from(active_bg);
        for (i, ch) in [expected_active.r, expected_active.g, expected_active.b]
            .into_iter()
            .enumerate()
        {
            assert!(
                (f32::from(active_idle[i]) - ch * 255.0).abs() <= 1.0,
                "{theme:?} active tab channel {i}: {active_idle:?}"
            );
        }
        hover_at(ax as f32 + 0.5, ay as f32 + 0.5);
        assert_eq!(
            pixel(ax, ay),
            active_idle,
            "{theme:?}: hovering active tab must not alter its indicator"
        );

        // 2. Unchecked tab uses --affine-v2-switch-buttonBackground-hover over the track.
        let unchecked_tab = bounds("desktop.inspector.tab.info");
        let ux = (unchecked_tab.x + unchecked_tab.width - 3.0) as u32;
        let uy = (unchecked_tab.y + 4.0) as u32;
        hover_at(1278.0, 798.0);
        let unchecked_idle = pixel(ux, uy);
        let expected_track = Rgba::from(track_bg);
        for (i, ch) in [expected_track.r, expected_track.g, expected_track.b]
            .into_iter()
            .enumerate()
        {
            assert!(
                (f32::from(unchecked_idle[i]) - ch * 255.0).abs() <= 1.0,
                "{theme:?} track channel {i}: {unchecked_idle:?}"
            );
        }
        hover_at(ux as f32 + 0.5, uy as f32 + 0.5);
        let unchecked_hovered = pixel(ux, uy);
        let hover_rgba = Rgba::from(switch_hover);
        for (i, ch) in [hover_rgba.r, hover_rgba.g, hover_rgba.b]
            .into_iter()
            .enumerate()
        {
            let expected = (ch * 255.0 * hover_rgba.a
                + f32::from(unchecked_idle[i]) * (1.0 - hover_rgba.a))
                .round();
            assert!(
                (f32::from(unchecked_hovered[i]) - expected).abs() <= 1.0,
                "{theme:?} unchecked tab hover channel {i}: {unchecked_idle:?} -> {unchecked_hovered:?}"
            );
        }
        assert_ne!(unchecked_hovered, active_idle);

        // 3. Outline heading row hover matches layer/background/hoverOverlay (palette.hover_overlay).
        let row = bounds("desktop.inspector.heading.h2-1");
        let rx = (row.x + row.width * 0.85) as u32;
        let ry = (row.y + row.height / 2.0) as u32;
        hover_at(1278.0, 798.0);
        let row_idle = pixel(rx, ry);
        hover_at(rx as f32 + 0.5, ry as f32 + 0.5);
        let row_hovered = pixel(rx, ry);
        let overlay = Rgba::from(palette.hover_overlay);
        for (i, ch) in [overlay.r, overlay.g, overlay.b].into_iter().enumerate() {
            let expected =
                (ch * 255.0 * overlay.a + f32::from(row_idle[i]) * (1.0 - overlay.a)).round();
            assert!(
                (f32::from(row_hovered[i]) - expected).abs() <= 1.0,
                "{theme:?} outline row hover channel {i}: {row_idle:?} -> {row_hovered:?}"
            );
        }
    }
}
