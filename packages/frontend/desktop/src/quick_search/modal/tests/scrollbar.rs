use super::*;

#[test]
fn quick_search_transparent_backdrop_popover_shadow_and_scrollbar_clearance() {
    use ui::Background;

    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let (app, handle, window) = open_test_shell(theme);
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| shell.open_search(window, cx))
                .expect("desktop view");
        });
        window.request_frame();
        let (hover_x, hover_y, modal) = app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    let state = shell.state();
                    let qs = &state.quick_search;
                    let items = qs.items_with_split(&state.store, &state.split);
                    let ends = items.row_ends();
                    let content_height = ends.last().copied().unwrap_or(0.0);
                    let visible_height = list_height(ends, content_height, 1280.0, 800.0, 422.0);
                    assert!(content_height > visible_height);

                    let palette = crate::palette_for(theme);
                    let snapshot = window.frame_snapshot();
                    let backdrop = snapshot.elements["desktop.qs.backdrop"].bounds;
                    let modal = snapshot.elements["desktop.qs.modal"].bounds;
                    let scene = window.rendered_scene();

                    let backdrop_bounds = Bounds::new(
                        point(px(backdrop.x), px(backdrop.y)),
                        size(px(backdrop.width), px(backdrop.height)),
                    )
                    .scale(1.0);
                    assert!(
                        !scene.quads.iter().any(|q| {
                            q.bounds == backdrop_bounds
                                && q.background == Background::from(palette.scrim)
                        }),
                        "{theme:?}: desktop.qs.backdrop must be transparent"
                    );

                    let expected_shadows: Vec<ui::BoxShadow> =
                        crate::theme_shadow(theme, "--affine-popover-shadow");
                    // The scene holds sigma, which is half of the CSS blur radius.
                    let expected_sigma = f32::from(expected_shadows[0].blur_radius) / 2.0;
                    assert!(
                        scene
                            .shadows
                            .iter()
                            .any(|s| (s.blur_radius.as_f32() - expected_sigma).abs() < 0.01),
                        "{theme:?}: modal must use --affine-popover-shadow"
                    );
                    assert!(
                        scene.shadows.iter().all(|s| s.blur_radius.as_f32() < 30.0),
                        "{theme:?}: modal must not use 80px --affine-cmd-shadow halo"
                    );

                    assert!(
                        !snapshot.elements.contains_key("desktop.qs.scrollbar.thumb"),
                        "{theme:?}: QuickSearch scrollbar must stay hidden until hovered"
                    );

                    let results_bounds = snapshot.elements["desktop.qs.results"].bounds;
                    (results_bounds.x + 24.0, results_bounds.y + 24.0, modal)
                })
                .expect("desktop view")
        });

        // Hover the results viewport to reveal the VerticalScrollbar thumb.
        window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(px(hover_x), px(hover_y)),
            pressed_button: None,
            modifiers: ui::Modifiers::none(),
        }));
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let tokens = crate::theme_tokens_for(theme);
                    let snapshot = window.frame_snapshot();
                    let scene = window.rendered_scene();
                    let thumb = snapshot.elements["desktop.qs.scrollbar.thumb"].bounds;
                    let scrollbar_color = Background::from(crate::theme_color(
                        tokens,
                        "--affine-divider-color",
                        tokens.border,
                    ));
                    let expected_x = modal.x + modal.width - 14.0;
                    assert!(
                        (thumb.width - 8.0).abs() < 0.01 && (thumb.x - expected_x).abs() < 0.5,
                        "{theme:?}: expected 8px VerticalScrollbar thumb at x={expected_x}, got {thumb:?}"
                    );
                    assert!(
                        scene.quads.iter().any(|q| {
                            q.background == scrollbar_color
                                && (q.bounds.size.width.as_f32() - 8.0).abs() < 0.01
                                && (q.bounds.origin.x.as_f32() - thumb.x).abs() < 0.5
                        }),
                        "{theme:?}: expected --affine-divider-color thumb quad at x={}",
                        thumb.x
                    );

                    let doc_rows: Vec<_> = snapshot
                        .elements
                        .iter()
                        .filter(|(id, _)| id.starts_with("desktop.qs.doc."))
                        .collect();
                    assert!(!doc_rows.is_empty());
                    for (id, el) in doc_rows {
                        let row_right = el.bounds.x + el.bounds.width;
                        assert!(
                            row_right <= thumb.x + 0.5,
                            "{theme:?}: row {id} right={row_right} must clear thumb.x={}",
                            thumb.x
                        );
                        // Timestamp sits inside the row's 12px right padding.
                        assert!(
                            thumb.x - (row_right - 12.0) >= 8.0,
                            "{theme:?}: timestamp in {id} must keep >= 8px clearance from scrollbar"
                        );
                    }
                })
                .expect("desktop view");
        });
    }
}

#[test]
fn quick_search_vertical_scrollbar_hover_drag_track_click_wheel_and_rtl() {
    for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |window, cx| {
                    window.set_root_layout_direction(direction);
                    cx.new(|cx| DesktopShellView::new(state, cx))
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| shell.open_search(window, cx))
                .expect("open search");
        });
        window.request_frame();

        // 1. Hidden before hover; appears on hover over desktop.qs.results at inline end.
        let (results_bounds, hover_pt) = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    assert!(!snap.elements.contains_key("desktop.qs.scrollbar.thumb"));
                    let r = snap.elements["desktop.qs.results"].bounds;
                    (r, point(px(r.x + r.width * 0.5), px(r.y + 24.0)))
                })
                .expect("desktop view")
        });
        window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: hover_pt,
            pressed_button: None,
            modifiers: ui::Modifiers::none(),
        }));
        window.request_frame();

        let thumb = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let thumb = snap.elements["desktop.qs.scrollbar.thumb"].bounds;
                    match direction {
                        ui::Direction::Ltr => assert!(
                            (thumb.x + thumb.width - (results_bounds.x + results_bounds.width))
                                .abs()
                                < 0.5,
                            "LTR thumb {thumb:?} must sit at right edge of {results_bounds:?}"
                        ),
                        ui::Direction::Rtl => assert!(
                            (thumb.x - results_bounds.x).abs() < 0.5,
                            "RTL thumb {thumb:?} must sit at left edge of {results_bounds:?}"
                        ),
                    }
                    thumb
                })
                .expect("desktop view")
        });

        // 2. Track click jumps scroll_y without dismissing QuickSearch or opening a row.
        let track_x = thumb.x + thumb.width * 0.5;
        let track_click_y = results_bounds.y + results_bounds.height - 20.0;
        window.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(track_x), px(track_click_y)),
            modifiers: ui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        window.dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(track_x), px(track_click_y)),
            modifiers: ui::Modifiers::none(),
            click_count: 1,
        }));
        window.request_frame();
        let after_track_click = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(
                        shell.state().quick_search.open,
                        "{direction:?}: track click must not dismiss QuickSearch"
                    );
                    shell.state().quick_search.scroll_y
                })
                .expect("desktop view")
        });
        assert!(
            after_track_click > 0.0,
            "{direction:?}: track click must advance quick_search.scroll_y"
        );

        // 3. Drag thumb back to top and verify clamp to 0.0 without dismissing QuickSearch.
        let moved_thumb = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements["desktop.qs.scrollbar.thumb"].bounds
                })
                .expect("desktop view")
        });
        let grab_pt = point(
            px(moved_thumb.x + moved_thumb.width * 0.5),
            px(moved_thumb.y + moved_thumb.height * 0.5),
        );
        window.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: MouseButton::Left,
            position: grab_pt,
            modifiers: ui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(grab_pt.x, px(results_bounds.y - 40.0)),
            pressed_button: Some(MouseButton::Left),
            modifiers: ui::Modifiers::none(),
        }));
        window.dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: MouseButton::Left,
            position: point(grab_pt.x, px(results_bounds.y - 40.0)),
            modifiers: ui::Modifiers::none(),
            click_count: 1,
        }));
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(shell.state().quick_search.open);
                    assert_eq!(shell.state().quick_search.scroll_y, 0.0);
                })
                .expect("desktop view");
        });

        // 4. Wheel over the track passes through (.block_mouse_except_scroll).
        window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(track_x), px(results_bounds.y + 30.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
            modifiers: ui::Modifiers::none(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        window.request_frame();
        let after_wheel = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.state().quick_search.scroll_y)
                .expect("desktop view")
        });
        assert!(
            after_wheel > 0.0,
            "{direction:?}: wheel over track must scroll QuickSearch results"
        );

        // 5. Same-frame mixed scrolling (without intermediate request_frame) accumulates
        //    deltas cleanly: track click + immediate wheel, and consecutive wheel events.
        window.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(track_x), px(track_click_y)),
            modifiers: ui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        window.dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(track_x), px(track_click_y)),
            modifiers: ui::Modifiers::none(),
            click_count: 1,
        }));
        let after_same_frame_click = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.state().quick_search.scroll_y)
                .expect("desktop view")
        });
        window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(track_x), px(results_bounds.y + 30.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(40.0))),
            modifiers: ui::Modifiers::none(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        let after_mixed = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.state().quick_search.scroll_y)
                .expect("desktop view")
        });
        assert!(
            (after_mixed - (after_same_frame_click - 40.0).max(0.0)).abs() < 0.01,
            "{direction:?}: same-frame track click + wheel must accumulate (click={after_same_frame_click}, mixed={after_mixed})"
        );
        // Two consecutive wheel events without a frame in between accumulate both deltas.
        window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(track_x), px(results_bounds.y + 30.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(20.0))),
            modifiers: ui::Modifiers::none(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(track_x), px(results_bounds.y + 30.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(20.0))),
            modifiers: ui::Modifiers::none(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        let after_two_wheels = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.state().quick_search.scroll_y)
                .expect("desktop view")
        });
        assert!(
            (after_two_wheels - (after_mixed - 40.0).max(0.0)).abs() < 0.01,
            "{direction:?}: consecutive same-frame wheels must accumulate (before={after_mixed}, after={after_two_wheels})"
        );

        // 6. Stale generation or closed QuickSearch ignores scroll/track callbacks.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    shell.state.quick_search.block_query.generation += 1;
                    shell.state.quick_search.scroll_y = 0.0;
                })
                .expect("bump generation");
        });
        window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(track_x), px(results_bounds.y + 30.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-80.0))),
            modifiers: ui::Modifiers::none(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        let stale_gen_scroll = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.state().quick_search.scroll_y)
                .expect("desktop view")
        });
        assert_eq!(
            stale_gen_scroll, 0.0,
            "{direction:?}: stale generation must not write back scroll_y"
        );
        window.request_frame();

        // 7. Leaving results hides the thumb after 600 ms.
        window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(px(4.0), px(4.0)),
            pressed_button: None,
            modifiers: ui::Modifiers::none(),
        }));
        window.request_frame();
        platform.advance_clock(std::time::Duration::from_millis(650));
        platform.run_until_parked();
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    assert!(
                        !window
                            .frame_snapshot()
                            .elements
                            .contains_key("desktop.qs.scrollbar.thumb"),
                        "{direction:?}: thumb must hide 600 ms after pointer leaves results"
                    );
                })
                .expect("desktop view");
        });
    }
}

#[test]
fn quick_search_scrollbar_drag_does_not_carry_over_across_query_generation_change() {
    let (app, handle, mut window) =
        open_test_shell_with_state(scale_search_state(ThemeMode::Light));
    app.update(|cx| {
        handle
            .update(cx, |shell, window, cx| {
                shell.open_search(window, cx);
            })
            .expect("desktop view");
    });
    window.request_frame();

    let (hover_x, hover_y) = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let b = window.frame_snapshot().elements["desktop.qs.results"].bounds;
                (b.x + 24.0, b.y + 24.0)
            })
            .expect("desktop view")
    });
    window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: point(px(hover_x), px(hover_y)),
        pressed_button: None,
        modifiers: ui::Modifiers::none(),
    }));
    window.request_frame();

    // Grab the scrollbar thumb in the initial query generation.
    let (thumb_x, thumb_y, results_bottom, gen_before) = app.update(|cx| {
        handle
            .update(cx, |shell, window, _| {
                let elements = &window.frame_snapshot().elements;
                let thumb = elements["desktop.qs.scrollbar.thumb"].bounds;
                let results = elements["desktop.qs.results"].bounds;
                (
                    thumb.x + thumb.width * 0.5,
                    thumb.y + thumb.height * 0.5,
                    results.y + results.height - 8.0,
                    shell.state.quick_search.block_query.generation,
                )
            })
            .expect("desktop view")
    });
    window.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
        button: ui::MouseButton::Left,
        position: point(px(thumb_x), px(thumb_y)),
        modifiers: ui::Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    window.request_frame();

    // While still holding the mouse button, type a new query (advancing block_query.generation).
    let mut input = window.take_input_handler().expect("search input");
    input.replace_text_in_range(None, "scale");
    window.set_input_handler(input);
    window.request_frame();

    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                assert!(
                    shell.state.quick_search.block_query.generation > gen_before,
                    "changing query must advance block_query.generation"
                );
                assert_eq!(shell.state.quick_search.scroll_y, 0.0);
            })
            .expect("desktop view");
    });

    // Continuing to drag with the old press must not scroll the new generation's list.
    window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: point(px(thumb_x), px(results_bottom)),
        pressed_button: Some(ui::MouseButton::Left),
        modifiers: ui::Modifiers::none(),
    }));
    window.request_frame();
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                assert_eq!(
                    shell.state.quick_search.scroll_y, 0.0,
                    "stale scrollbar grab from an older query generation must not scroll new results"
                );
            })
            .expect("desktop view");
    });

    // Releasing and starting a fresh drag in the new generation scrolls normally.
    window.dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
        button: ui::MouseButton::Left,
        position: point(px(thumb_x), px(results_bottom)),
        modifiers: ui::Modifiers::none(),
        click_count: 1,
    }));
    window.request_frame();
    let (new_thumb_x, new_thumb_y) = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let thumb = window.frame_snapshot().elements["desktop.qs.scrollbar.thumb"].bounds;
                (thumb.x + thumb.width * 0.5, thumb.y + thumb.height * 0.5)
            })
            .expect("desktop view")
    });
    window.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
        button: ui::MouseButton::Left,
        position: point(px(new_thumb_x), px(new_thumb_y)),
        modifiers: ui::Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: point(px(new_thumb_x), px(results_bottom)),
        pressed_button: Some(ui::MouseButton::Left),
        modifiers: ui::Modifiers::none(),
    }));
    window.request_frame();
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                assert!(
                    shell.state.quick_search.scroll_y > 0.0,
                    "fresh scrollbar drag after release must scroll the new query results"
                );
            })
            .expect("desktop view");
    });
}

#[test]
fn quick_search_scrollbar_drag_does_not_carry_over_across_tag_filter_exit() {
    for exit_key in ["backspace", "escape"] {
        let (app, handle, window) =
            open_test_shell_with_state(scale_search_state(ThemeMode::Light));
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.enter_tag_filter_mode(window, cx);
                })
                .expect("desktop view");
        });
        window.request_frame();

        let (hover_x, hover_y) = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let b = window.frame_snapshot().elements["desktop.qs.results"].bounds;
                    (b.x + 24.0, b.y + 24.0)
                })
                .expect("desktop view")
        });
        window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(px(hover_x), px(hover_y)),
            pressed_button: None,
            modifiers: ui::Modifiers::none(),
        }));
        window.request_frame();

        // Grab the scrollbar thumb while in tag-filter mode.
        let (thumb_x, thumb_y, results_bottom, gen_before) = app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    let thumb = elements["desktop.qs.scrollbar.thumb"].bounds;
                    let results = elements["desktop.qs.results"].bounds;
                    (
                        thumb.x + thumb.width * 0.5,
                        thumb.y + thumb.height * 0.5,
                        results.y + results.height - 8.0,
                        shell.state.quick_search.block_query.generation,
                    )
                })
                .expect("desktop view")
        });
        window.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: ui::MouseButton::Left,
            position: point(px(thumb_x), px(thumb_y)),
            modifiers: ui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        window.request_frame();

        // Exit tag-filter mode via Backspace or Escape while still holding the thumb.
        window.dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
            keystroke: Keystroke::parse(exit_key).expect("exit key"),
            is_held: false,
            prefer_character_input: false,
        }));
        window.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(
                        shell.state.quick_search.open,
                        "{exit_key}: modal must remain open when exiting tag-filter mode"
                    );
                    assert!(
                        !shell.state.quick_search.tag_filter_mode,
                        "{exit_key}: must exit tag-filter mode"
                    );
                    assert!(
                        shell.state.quick_search.block_query.generation > gen_before,
                        "{exit_key}: exiting tag-filter mode must advance generation"
                    );
                    assert_eq!(shell.state.quick_search.scroll_y, 0.0);
                })
                .expect("desktop view");
        });

        // Continuing to drag with the old press must not scroll the normal results list.
        window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(px(thumb_x), px(results_bottom)),
            pressed_button: Some(ui::MouseButton::Left),
            modifiers: ui::Modifiers::none(),
        }));
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert_eq!(
                        shell.state.quick_search.scroll_y, 0.0,
                        "{exit_key}: stale scrollbar grab from tag-filter mode must not scroll normal results"
                    );
                })
                .expect("desktop view");
        });

        // Releasing and starting a fresh drag scrolls the normal results list normally.
        window.dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: ui::MouseButton::Left,
            position: point(px(thumb_x), px(results_bottom)),
            modifiers: ui::Modifiers::none(),
            click_count: 1,
        }));
        window.request_frame();
        let (new_thumb_x, new_thumb_y) = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let thumb =
                        window.frame_snapshot().elements["desktop.qs.scrollbar.thumb"].bounds;
                    (thumb.x + thumb.width * 0.5, thumb.y + thumb.height * 0.5)
                })
                .expect("desktop view")
        });
        window.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: ui::MouseButton::Left,
            position: point(px(new_thumb_x), px(new_thumb_y)),
            modifiers: ui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(px(new_thumb_x), px(results_bottom)),
            pressed_button: Some(ui::MouseButton::Left),
            modifiers: ui::Modifiers::none(),
        }));
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(
                        shell.state.quick_search.scroll_y > 0.0,
                        "{exit_key}: fresh scrollbar drag after release must scroll normal results"
                    );
                })
                .expect("desktop view");
        });
    }
}
