use std::time::Duration;

use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, Modifiers, MouseMoveEvent,
    PlatformInput, WindowBounds, WindowOptions, audit_frame_snapshot, point, px, size,
};
use ui_tokens::ThemeMode;

use super::{available_tabs, effective_tab};
use crate::{
    DesktopAppState, DesktopRoute, DesktopShellView, DocInspectorTab, register_desktop_fonts,
};

#[test]
fn non_doc_routes_expose_expected_tabs_and_restore_remembered_tab() {
    let routes = [
        (
            DesktopRoute::AllDocs,
            &[DocInspectorTab::Journal][..],
            Some(DocInspectorTab::Journal),
        ),
        (
            DesktopRoute::Journals,
            &[DocInspectorTab::Journal][..],
            Some(DocInspectorTab::Journal),
        ),
        (
            DesktopRoute::Collection("col-1".into()),
            &[DocInspectorTab::Journal][..],
            Some(DocInspectorTab::Journal),
        ),
        (
            DesktopRoute::Tag("tag-1".into()),
            &[DocInspectorTab::Journal][..],
            Some(DocInspectorTab::Journal),
        ),
        (DesktopRoute::Trash, &[][..], None),
    ];

    for (route, expected_tabs, expected_effective) in &routes {
        assert_eq!(available_tabs(route), *expected_tabs, "route={route:?}");
        for remembered in [
            DocInspectorTab::Info,
            DocInspectorTab::Journal,
            DocInspectorTab::Outline,
            DocInspectorTab::Frame,
        ] {
            assert_eq!(
                effective_tab(route, remembered),
                *expected_effective,
                "route={route:?} remembered={remembered:?}"
            );
        }
    }

    for remembered in [
        DocInspectorTab::Info,
        DocInspectorTab::Outline,
        DocInspectorTab::Frame,
    ] {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("fonts");
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.open_doc_in_active_pane("doc-sync");
            state.inspector_tab = Some(remembered);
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
            .expect("open window")
        });
        let win = platform.windows().into_iter().next().expect("window");
        win.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    for id in [
                        "desktop.inspector.tab.info",
                        "desktop.inspector.tab.journal",
                        "desktop.inspector.tab.outline",
                        "desktop.inspector.tab.frame",
                    ] {
                        assert!(els.contains_key(id), "doc route missing {id}");
                    }
                })
                .unwrap();
        });

        for (route, expected_tabs, _) in &routes {
            if *route == DesktopRoute::Journals {
                continue;
            }
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.state.navigate_active_pane(route.clone());
                        cx.notify();
                    })
                    .unwrap();
            });
            win.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, _| {
                        assert_eq!(
                            shell.state.inspector_tab,
                            Some(remembered),
                            "route={route:?} must preserve remembered tab"
                        );
                        let els = &window.frame_snapshot().elements;
                        assert!(!els.contains_key("desktop.inspector.tab.info"));
                        assert!(!els.contains_key("desktop.inspector.tab.outline"));
                        assert!(!els.contains_key("desktop.inspector.tab.frame"));
                        if expected_tabs.is_empty() {
                            assert!(!els.contains_key("desktop.inspector.tab.journal"));
                            assert!(!els.contains_key("desktop.inspector.journal.today"));
                            assert!(els.contains_key("desktop.inspector.empty"));
                        } else {
                            assert!(els.contains_key("desktop.inspector.tab.journal"));
                            assert!(els.contains_key("desktop.inspector.journal.today"));
                            assert!(!els.contains_key("desktop.inspector.empty"));
                        }
                    })
                    .unwrap();
            });
        }

        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state.open_doc_in_active_pane("doc-sync");
                    cx.notify();
                })
                .unwrap();
        });
        win.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    assert_eq!(shell.state.inspector_tab, Some(remembered));
                    let els = &window.frame_snapshot().elements;
                    for id in [
                        "desktop.inspector.tab.info",
                        "desktop.inspector.tab.journal",
                        "desktop.inspector.tab.outline",
                        "desktop.inspector.tab.frame",
                    ] {
                        assert!(els.contains_key(id), "returned doc route missing {id}");
                    }
                    assert!(!els.contains_key("desktop.inspector.empty"));
                })
                .unwrap();
        });
    }
}

#[test]
fn tab_tooltip_clears_sibling_tabs_and_stays_inside_right_edge() {
    let tab_cases = [
        ("desktop.inspector.tab.info", "Properties"),
        ("desktop.inspector.tab.journal", "Journal"),
        ("desktop.inspector.tab.outline", "Outline"),
        ("desktop.inspector.tab.frame", "Frame"),
    ];

    for (vp_w, vp_h) in [(1280_u32, 800_u32), (480, 800)] {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let platform = HeadlessPlatform::new(vp_w, vp_h, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("fonts");
                let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
                state.open_doc_in_active_pane("doc-sync");
                state.inspector_tab = Some(DocInspectorTab::Info);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(vp_w as f32), px(vp_h as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("open window")
            });
            let win = platform.windows().into_iter().next().expect("window");
            win.request_frame();

            for (tab_id, expected_label) in tab_cases {
                let center = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let b = window.frame_snapshot().elements[tab_id].bounds;
                            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                        })
                        .unwrap()
                });
                win.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: center,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }));
                platform.advance_clock(Duration::from_millis(600));
                platform.run_until_parked();
                win.request_frame();

                app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let snapshot = window.frame_snapshot();
                            let violations: Vec<_> = audit_frame_snapshot(snapshot)
                                .into_iter()
                                .filter(|v| v.element_id.starts_with("desktop.inspector"))
                                .collect();
                            assert!(
                                violations.is_empty(),
                                "{vp_w}x{vp_h} {theme:?} {tab_id}: frame-audit {violations:?}"
                            );
                            let els = &snapshot.elements;
                            let tip = els
                                .get("desktop.inspector.tab.tooltip")
                                .expect("tab tooltip should appear on hover");
                            assert_eq!(tip.text.as_deref(), Some(expected_label));
                            let tb = &tip.bounds;
                            let hovered = &els[tab_id].bounds;
                            assert!(
                                tb.y >= hovered.y + hovered.height + 4.0,
                                "{tab_id}: tooltip y={} must sit below tab bottom={}",
                                tb.y,
                                hovered.y + hovered.height
                            );
                            assert!(
                                tb.x >= -0.5 && tb.x + tb.width <= vp_w as f32 + 0.5,
                                "{tab_id}: tooltip ({}, {}) overflows viewport {vp_w}",
                                tb.x,
                                tb.x + tb.width
                            );
                            for (sibling_id, _) in tab_cases {
                                let sb = &els[sibling_id].bounds;
                                let overlaps = tb.x < sb.x + sb.width
                                    && tb.x + tb.width > sb.x
                                    && tb.y < sb.y + sb.height
                                    && tb.y + tb.height > sb.y;
                                assert!(
                                    !overlaps,
                                    "{tab_id}: tooltip {tb:?} overlaps sibling {sibling_id} {sb:?}"
                                );
                            }
                        })
                        .unwrap();
                });
            }
        }
    }
}

#[test]
fn clicking_active_nondoc_journal_tab_preserves_remembered_doc_tab() {
    let routes = [
        DesktopRoute::AllDocs,
        DesktopRoute::Collection("col-1".into()),
        DesktopRoute::Tag("tag-1".into()),
        DesktopRoute::Journals,
    ];

    for route in routes {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("fonts");
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.open_doc_in_active_pane("doc-sync");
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
            .expect("open window")
        });
        let win = platform.windows().into_iter().next().expect("window");
        win.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    if route == DesktopRoute::Journals {
                        shell.state.select_journal_date("2026-12-03");
                    } else {
                        shell.state.navigate_active_pane(route.clone());
                    }
                    cx.notify();
                })
                .unwrap();
        });
        win.request_frame();

        let journal_center = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let b =
                        window.frame_snapshot().elements["desktop.inspector.tab.journal"].bounds;
                    point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                })
                .unwrap()
        });
        win.simulate_click(journal_center);
        win.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert_eq!(
                        shell.state.inspector_tab,
                        Some(DocInspectorTab::Outline),
                        "clicking active journal tab on {route:?} must not overwrite remembered tab"
                    );
                })
                .unwrap();
        });

        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state.open_doc_in_active_pane("doc-sync");
                    cx.notify();
                })
                .unwrap();
        });
        win.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    assert_eq!(
                        effective_tab(
                            shell.state.split.active().active_route(),
                            shell.state.inspector_tab.expect("inspector open"),
                        ),
                        Some(DocInspectorTab::Outline),
                        "returning from {route:?} must restore Outline effective tab"
                    );
                    let els = &window.frame_snapshot().elements;
                    assert!(
                        els.keys()
                            .any(|k| k.starts_with("desktop.inspector.heading."))
                            || els.contains_key("desktop.inspector.outline.empty"),
                        "returning from {route:?} must render Outline panel"
                    );
                    assert!(
                        !els.contains_key("desktop.inspector.journal.today"),
                        "returning from {route:?} must not stay on Journal panel"
                    );
                })
                .unwrap();
        });
    }
}
