//! Focused tests for Edgeless Element Toolbar first-frame appearance after quick-connect / note
//! slice / MindMap branch creation, viewport-clamped single-row toolbar geometry, and dark-mode
//! default brush `{dark, light}` CRDT color serialization.

use std::path::PathBuf;

use serde_json::json;
use ui::{AppContext, audit_frame_snapshot};

use crate::theme::PlaygroundTheme;

use super::edgeless_toolbar_tests::start_edgeless_toolbar_view;

#[test]
fn first_frame_element_toolbar_after_quick_connect_note_slice_and_mindmap() {
    // 1. Default Edgeless showcase: a quick-connect click mounts Element
    //    Toolbar on Frame 1 immediately without waiting for a second frame.
    let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    crate::PlaygroundView::with_options(
                        crate::PlaygroundOptions {
                            mode: crate::PlaygroundMode::Edgeless,
                            ..Default::default()
                        },
                        cx,
                    )
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    app.update(|cx| {
        win.update(cx, |v, _w, cx| {
            v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
            v.edgeless_set_selection(["collect".to_string()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    let created = app
        .update(|cx| {
            win.update(cx, |v, _w, cx| {
                v.edgeless_quick_connect_click("collect", super::QuickConnectDirection::East, cx)
            })
        })
        .unwrap();
    assert!(
        created.is_some(),
        "quick-connect click should create a new shape"
    );
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar"),
        "Element Toolbar must appear on Frame 1 immediately after quick-connect"
    );
    if let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") {
        let out_dir = PathBuf::from(&dir);
        std::fs::create_dir_all(&out_dir).unwrap();
        let img = app
            .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
            .unwrap()
            .expect("render_to_image failed");
        img.save(out_dir.join("edgeless-quick-connect-frame1-toolbar.png"))
            .expect("save png failed");
    }

    // 2. Unconditional Note slice & MindMap branch creation on `start_edgeless_toolbar_view`
    //    (which seeds 3-paragraph `note-main` and `mm-1` with `mm-root` / `mm-c1` / `mm-c2`).
    let (_tb_platform, tb_app, tb_win, tb_hw) = start_edgeless_toolbar_view();
    let sliced = tb_app
        .update(|cx| {
            tb_win.update(cx, |v, _w, cx| {
                v.edgeless_set_selection(["note-main".to_string()], cx);
                v.edgeless_slice_selected_note(1, cx)
            })
        })
        .unwrap()
        .expect("note slice at index 1 must succeed on 3-paragraph note-main");
    tb_hw.request_frame();
    let snap_note = tb_app
        .update(|cx| tb_win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap_note
            .elements
            .contains_key("chrome.edgeless_element_toolbar"),
        "Element Toolbar must appear on Frame 1 immediately after note slice (note-main -> {sliced})"
    );

    tb_app
        .update(|cx| {
            tb_win.update(cx, |v, _w, cx| {
                v.edgeless_set_selection(["mm-c1".to_string()], cx);
                v.apply_edgeless_element_action(super::EdgelessElementAction::AddMindmapChild, cx);
            })
        })
        .unwrap();
    tb_hw.request_frame();
    let snap_mm = tb_app
        .update(|cx| tb_win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap_mm.elements.contains_key("edgeless.inline_edit"),
        "The new MindMap child opens in its label editor on the first frame"
    );
}

#[test]
fn element_toolbar_flipped_below_clears_south_quick_connect_and_narrow_viewports() {
    // 1. Top-edge shape forces Element Toolbar to flip below and clear the south quick-connect arrow.
    let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    crate::PlaygroundView::with_options(
                        crate::PlaygroundOptions {
                            mode: crate::PlaygroundMode::Edgeless,
                            ..Default::default()
                        },
                        cx,
                    )
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    // Shape "collect" is at y=522, h=82 (bottom=604). Pan camera y=510 so shape top is 12px from top.
    app.update(|cx| {
        win.update(cx, |v, _w, cx| {
            v.set_edgeless_camera(600.0, 510.0, 1.0, cx);
            v.edgeless_set_selection(["collect".to_string()], cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let tb = snap
        .elements
        .get("chrome.edgeless_element_toolbar")
        .expect("element toolbar must mount when flipped below");
    let shape_bottom_screen = crate::TOPBAR_HEIGHT + (522.0 + 82.0 - 510.0);
    assert!(
        tb.bounds.y >= shape_bottom_screen + 40.0 - 1.0,
        "flipped Element Toolbar y={} must clear south quick-connect arrow below shape_bottom={shape_bottom_screen}",
        tb.bounds.y
    );

    // 2. Narrow 390x844 viewport passes frame audit with zero clipped/overlapping controls.
    let narrow_platform = ui::HeadlessPlatform::new(390, 844, 1.0);
    let narrow_app = ui::Application::with_platform(narrow_platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let narrow_win = narrow_app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    crate::PlaygroundView::with_options(
                        crate::PlaygroundOptions {
                            mode: crate::PlaygroundMode::Edgeless,
                            form_factor: crate::block_flow::FormFactor::Tablet,
                            ..Default::default()
                        },
                        cx,
                    )
                })
            })
        })
        .unwrap();
    let narrow_hw = narrow_platform.windows().into_iter().next().unwrap();
    narrow_app
        .update(|cx| {
            narrow_win.update(cx, |v, _w, cx| {
                v.set_edgeless_camera(700.0, 300.0, 1.0, cx);
                v.edgeless_set_selection(["collect".to_string()], cx);
            })
        })
        .unwrap();
    narrow_hw.request_frame();
    let narrow_snap = narrow_app
        .update(|cx| narrow_win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let narrow_viols = audit_frame_snapshot(&narrow_snap);
    assert!(
        narrow_viols.is_empty(),
        "narrow 390x844 Element Toolbar frame audit violations: {narrow_viols:#?}"
    );
    let narrow_tb = narrow_snap
        .elements
        .get("chrome.edgeless_element_toolbar")
        .expect("narrow viewport element toolbar must mount");
    assert!(
        narrow_tb.bounds.x >= 0.0 && narrow_tb.bounds.x + narrow_tb.bounds.width <= 390.5,
        "narrow Element Toolbar must stay within 390px viewport, got {:?}",
        narrow_tb.bounds
    );
    let mut row_counts = std::collections::BTreeMap::<i32, usize>::new();
    for (id, el) in &narrow_snap.elements {
        if id.starts_with("chrome.edgeless_element_toolbar.") {
            let bucket = (el.bounds.y / 10.0).round() as i32;
            *row_counts.entry(bucket).or_default() += 1;
        }
    }
    for (bucket, count) in &row_counts {
        assert!(
            *count >= 4,
            "narrow Element Toolbar row {bucket} has orphan count {count}: {row_counts:?}"
        );
    }
    if let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") {
        let out_dir = PathBuf::from(&dir);
        std::fs::create_dir_all(&out_dir).unwrap();
        let img = narrow_app
            .update(|cx| narrow_win.update(cx, |_, window, _| window.render_to_image()))
            .unwrap()
            .expect("render_to_image failed");
        img.save(out_dir.join("edgeless-narrow-390-toolbar.png"))
            .expect("save png failed");
    }

    // 3. Phone 320x568 viewport passes frame audit with zero clipped/overlapping toolbar controls.
    let phone320_platform = ui::HeadlessPlatform::new(320, 568, 1.0);
    let phone320_app =
        ui::Application::with_platform(phone320_platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
    let phone320_win = phone320_app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    crate::PlaygroundView::with_options(
                        crate::PlaygroundOptions {
                            mode: crate::PlaygroundMode::Edgeless,
                            form_factor: crate::block_flow::FormFactor::Phone,
                            ..Default::default()
                        },
                        cx,
                    )
                })
            })
        })
        .unwrap();
    let phone320_hw = phone320_platform.windows().into_iter().next().unwrap();
    phone320_app
        .update(|cx| {
            phone320_win.update(cx, |v, _w, cx| {
                v.set_edgeless_camera(700.0, 300.0, 1.0, cx);
                v.edgeless_set_selection(["collect".to_string()], cx);
            })
        })
        .unwrap();
    phone320_hw.request_frame();
    let phone320_snap = phone320_app
        .update(|cx| phone320_win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let phone320_viols = audit_frame_snapshot(&phone320_snap);
    assert!(
        phone320_viols.is_empty(),
        "320x568 Element Toolbar frame audit violations: {phone320_viols:#?}"
    );
}

#[test]
fn dark_mode_default_brush_color_writes_theme_object_and_renders_bright_ink() {
    let light_default = PlaygroundTheme::Light
        .css_color(super::DEFAULT_BRUSH_COLOR)
        .expect("light default brush color");
    let dark_default = PlaygroundTheme::Dark
        .css_color(super::DEFAULT_BRUSH_COLOR)
        .expect("dark default brush color");
    assert!(
        light_default.l < 0.2,
        "light default brush must be dark ink, got l={}",
        light_default.l
    );
    assert!(
        dark_default.l > 0.85,
        "dark default brush must invert to bright ink, got l={}",
        dark_default.l
    );

    let legacy_dark =
        super::resolve_edgeless_color(&json!("--affine-palette-line-black"), PlaygroundTheme::Dark)
            .expect("legacy line-black in dark theme");
    assert!(
        legacy_dark.l < 0.2,
        "legacy --affine-palette-line-black in dark theme must preserve Web ui-tokens rgb(35,35,35), got l={}",
        legacy_dark.l
    );

    let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    crate::PlaygroundView::with_options(
                        crate::PlaygroundOptions {
                            theme: PlaygroundTheme::Dark,
                            mode: crate::PlaygroundMode::Edgeless,
                            ..Default::default()
                        },
                        cx,
                    )
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
            v.edgeless_select_tool(super::EdgelessTool::Brush, w, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    hw.dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
        position: ui::point(ui::px(260.0), ui::px(220.0)),
        button: ui::MouseButton::Left,
        modifiers: ui::Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    }));
    hw.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: ui::point(ui::px(420.0), ui::px(250.0)),
        pressed_button: Some(ui::MouseButton::Left),
        modifiers: ui::Modifiers::default(),
    }));
    hw.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: ui::point(ui::px(580.0), ui::px(210.0)),
        pressed_button: Some(ui::MouseButton::Left),
        modifiers: ui::Modifiers::default(),
    }));
    hw.dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
        position: ui::point(ui::px(580.0), ui::px(210.0)),
        button: ui::MouseButton::Left,
        modifiers: ui::Modifiers::default(),
        click_count: 1,
    }));
    platform.run_until_parked();
    hw.request_frame();

    let brush_color_ok = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                let root = v.snapshot.as_ref()?.root.as_ref()?;
                for node in root.walk() {
                    if let blocksuite_playground_doc::read::BlockContent::Surface {
                        elements, ..
                    } = &node.content
                    {
                        for el in elements.iter().rev() {
                            if el.id.starts_with("brush:")
                                && let blocksuite_playground_doc::read::SurfaceElementKind::Brush(
                                    b,
                                ) = &el.kind
                            {
                                return Some(matches!(
                                    &b.color,
                                    blocksuite_playground_doc::read::ColorValue::Themed {
                                        dark,
                                        light,
                                    } if dark.eq_ignore_ascii_case("#ffffff")
                                        && light.eq_ignore_ascii_case("#000000")
                                ));
                            }
                        }
                    }
                }
                None
            })
        })
        .unwrap();
    assert_eq!(
        brush_color_ok,
        Some(true),
        "default-black brush stroke must persist `{{\"dark\":\"#ffffff\",\"light\":\"#000000\"}}` for JS 0.27.5 interoperability"
    );

    if let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") {
        let out_dir = PathBuf::from(&dir);
        std::fs::create_dir_all(&out_dir).unwrap();
        let img = app
            .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
            .unwrap()
            .expect("render_to_image failed");
        img.save(out_dir.join("edgeless-dark-brush-panel.png"))
            .expect("save png failed");
    }
}

#[test]
fn narrow_element_toolbar_keeps_more_on_the_same_row_and_anchors_its_menu() {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType, SurfaceElementSpec};
    use ui::{point, px};

    let platform = ui::HeadlessPlatform::new(390, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let mut doc = crate::room_client::DocState::new("narrow-more-menu", 205).unwrap();
    doc.workspace
        .create_page(crate::HOME_PAGE_ID, "Narrow Toolbar", 1)
        .unwrap();
    {
        let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Narrow Toolbar".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            "note-main",
            BlockSpec::Note {
                xywh: Some("[40,260,260,120]".into()),
            },
            Some("root"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "note-p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Narrow note".into(),
            },
            Some("note-main"),
            None,
            4,
        )
        .unwrap();
        page.add_block(
            "bm-narrow",
            BlockSpec::Bookmark {
                url: "https://affine.pro".into(),
                title: Some("AFFiNE".into()),
                description: None,
            },
            Some("surf"),
            None,
            5,
        )
        .unwrap();
        page.set_block_xywh("bm-narrow", [40.0, 260.0, 280.0, 110.0], 5)
            .unwrap();
        page.add_surface_element(
            "surf",
            "shape-a",
            "a1",
            SurfaceElementSpec::Shape {
                seed: 1,
                shape_type: "rect".into(),
                xywh: "[60,260,180,100]".into(),
                filled: true,
                text: Some("Box".into()),
            },
            6,
        )
        .unwrap();
    }
    let win = app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    let mut view = crate::PlaygroundView::with_options(
                        crate::PlaygroundOptions {
                            theme: PlaygroundTheme::Light,
                            mode: crate::PlaygroundMode::Edgeless,
                            ..Default::default()
                        },
                        cx,
                    );
                    view.set_document(doc, cx);
                    view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                    view
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();

    for (label, target_id) in [
        ("Bookmark", "bm-narrow"),
        ("Shape", "shape-a"),
        ("Note", "note-main"),
    ] {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection([target_id.into()], cx);
                v.apply_edgeless_element_action(
                    super::EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::More),
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();

        let (tb, more_btn, more_menu, menu_in_hitbox) = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    let snap = w.frame_snapshot().clone();
                    let tb = snap
                        .elements
                        .get("chrome.edgeless_element_toolbar")
                        .expect("toolbar")
                        .bounds;
                    let more_btn = snap
                        .elements
                        .get("chrome.edgeless_element_toolbar.more")
                        .expect("more button")
                        .bounds;
                    let more_menu = snap
                        .elements
                        .get("chrome.edgeless_element_toolbar.more_menu")
                        .expect("more menu")
                        .bounds;
                    let vp_origin = point(px(0.0), px(crate::TOPBAR_HEIGHT));
                    let menu_center = point(
                        px(more_menu.x + more_menu.width * 0.5),
                        px(more_menu.y + more_menu.height * 0.5),
                    );
                    let in_hitbox = v
                        .edgeless
                        .authoring
                        .point_in_toolbar(menu_center, vp_origin);
                    (tb, more_btn, more_menu, in_hitbox)
                })
            })
            .unwrap();

        assert!((tb.height - 36.0).abs() <= 0.5, "{label}: {tb:?}");
        assert!(
            more_btn.y >= tb.y
                && more_btn.y + more_btn.height <= tb.y + tb.height
                && more_btn.x + more_btn.width <= tb.x + tb.width,
            "{label}: More must stay in the toolbar row (toolbar={tb:?}, more={more_btn:?})"
        );
        let expected_x = more_btn.x.clamp(10.0, 380.0 - more_menu.width);
        assert!(
            (more_menu.x - expected_x).abs() <= 1.5,
            "{label}: More menu must anchor to its button within the viewport (expected x={expected_x}, menu={more_menu:?})"
        );
        assert!(
            more_menu.y >= tb.y + tb.height - 0.5 || more_menu.y + more_menu.height <= tb.y + 0.5,
            "{label}: More menu must clear the toolbar row (tb={tb:?}, more_menu={more_menu:?})"
        );
        assert!(
            menu_in_hitbox,
            "{label}: More menu bounds must be registered in toolbar_hitboxes"
        );
    }
}

#[test]
fn element_toolbar_tracks_visible_selection_and_closes_panels_when_the_context_changes() {
    use super::{EdgelessElementAction, ElementColorSlot, ElementSubMenu};
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();
    let frame = || {
        hw.request_frame();
        app.update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap()
    };
    for (change, visible) in [
        ("pan", true),
        ("zoom", true),
        ("partial", true),
        ("outside", false),
        ("selection", true),
        ("page", true),
    ] {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                v.edgeless_set_selection(["shape-a".into()], cx);
            })
        })
        .unwrap();
        let _ = frame();
        for action in [
            EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
            EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Fill),
        ] {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                    v.edgeless_set_selection(["shape-a".into()], cx);
                    v.apply_edgeless_element_action(action.clone(), cx);
                })
            })
            .unwrap();
            let _ = frame();
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    assert!(
                        v.edgeless.authoring.open_sub_menu.is_some()
                            || v.edgeless_element_color_picker().is_some()
                    );
                    match change {
                        "pan" => v.set_edgeless_camera(10.0, 0.0, 1.0, cx),
                        "zoom" => v.set_edgeless_camera(0.0, 0.0, 1.2, cx),
                        "partial" => v.set_edgeless_camera(555.0, 0.0, 1.0, cx),
                        "outside" => v.set_edgeless_camera(1000.0, 0.0, 1.0, cx),
                        "selection" => v.edgeless_set_selection(["shape-b".into()], cx),
                        _ => {
                            v.set_mode(crate::PlaygroundMode::Page, w, cx);
                            v.set_mode_immediate(crate::PlaygroundMode::Edgeless, cx);
                            v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                        }
                    }
                })
            })
            .unwrap();
            let snap = frame();
            assert_eq!(
                snap.elements
                    .contains_key("chrome.edgeless_element_toolbar"),
                visible,
                "{change}"
            );
            app.update(|cx| {
                win.update(cx, |v, _, _| {
                    assert!(
                        v.edgeless.authoring.open_sub_menu.is_none()
                            && v.edgeless_element_color_picker().is_none(),
                        "{change}"
                    );
                    if !visible {
                        assert!(v.edgeless.authoring.toolbar_hitboxes.is_empty());
                    }
                })
            })
            .unwrap();
        }
    }
}

#[cfg(test)]
mod toolbar_regressions {
    use super::start_edgeless_toolbar_view;
    use crate::edgeless::{
        EdgelessElementAction, ElementColorSlot, ElementSubMenu, find_surface_element,
    };

    #[test]
    fn shape_toolbar_starts_with_the_shape_action() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(["shape-a".into()], cx)
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_, w, _| {
                let snap = w.frame_snapshot();
                let bar = snap.elements["chrome.edgeless_element_toolbar"].bounds;
                let shape = snap.elements["chrome.edgeless_element_toolbar.shape_type"].bounds;
                assert!(
                    !snap
                        .elements
                        .contains_key("chrome.edgeless_element_toolbar.shape_grip")
                );
                assert!((shape.x - bar.x - 6.5).abs() <= 1.0, "{shape:?} {bar:?}");
            })
        })
        .unwrap();
    }

    #[test]
    fn mixed_group_and_shape_toolbar_actions_ignore_paint_order() {
        use crate::edgeless::SpatialItemKind;
        use y_octo::{Any, SessionValue};

        let (_, app, win, hw) = start_edgeless_toolbar_view();
        let group_id = app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.edgeless_set_selection(["shape-a", "shape-b"].map(str::to_owned), cx);
                view.apply_edgeless_element_action(EdgelessElementAction::Group, cx);
                view.edgeless
                    .authoring
                    .selection
                    .iter()
                    .next()
                    .unwrap()
                    .clone()
            })
            .unwrap()
        });

        let mut commands = None;
        for (index, first) in [
            ("a0", SpatialItemKind::Group),
            ("az", SpatialItemKind::Shape),
        ] {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let commit = view
                        .page_mut()
                        .unwrap()
                        .set_surface_element_field(
                            "surf",
                            &group_id,
                            "index",
                            SessionValue::Any(Any::String(index.into())),
                            100,
                        )
                        .unwrap();
                    if let Some(commit) = commit {
                        view.did_edgeless_doc_commit(commit, cx);
                    }
                    view.edgeless_set_selection([group_id.clone(), "shape-c".into()], cx);
                })
                .unwrap()
            });
            hw.request_frame();
            let actions: Vec<_> = app.update(|cx| {
                win.update(cx, |view, window, _| {
                    let first_selected = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| view.edgeless.authoring.selection.contains(&item.id))
                        .unwrap();
                    assert_eq!(first_selected.kind, first);
                    window
                        .frame_snapshot()
                        .elements
                        .keys()
                        .filter(|id| id.starts_with("chrome.edgeless_element_toolbar."))
                        .cloned()
                        .collect()
                })
                .unwrap()
            });
            assert!(
                actions
                    .iter()
                    .any(|id| id == "chrome.edgeless_element_toolbar.group")
            );
            if let Some(expected) = &commands {
                assert_eq!(&actions, expected);
            } else {
                commands = Some(actions);
            }
        }
    }

    #[test]
    fn mixed_selection_keeps_shared_actions_and_more_lock_undoes_once() {
        use ui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point, px};

        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(["shape-a", "note-main"].map(str::to_owned), cx);
                v.apply_edgeless_element_action(
                    EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();
        let click_at = app
            .update(|cx| {
                win.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let key = |suffix| format!("chrome.edgeless_element_toolbar.{suffix}");
                    for action in [
                        "group",
                        "align",
                        "lock",
                        "more.copy",
                        "more.duplicate",
                        "more.delete",
                        "more.bring_to_front",
                    ] {
                        assert!(snap.elements.contains_key(&key(action)), "missing {action}");
                    }
                    for action in ["shape_type", "fill", "note_style", "font_family"] {
                        assert!(
                            !snap.elements.contains_key(&key(action)),
                            "unexpected {action}"
                        );
                    }
                    let lock_btn = snap.elements[&key("lock")].bounds;
                    point(
                        px(lock_btn.x + lock_btn.width * 0.5),
                        px(lock_btn.y + lock_btn.height * 0.5),
                    )
                })
            })
            .unwrap();
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: click_at,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: click_at,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let selected = v.edgeless.authoring.single_selected().unwrap().id.clone();
                let (_, group) =
                    find_surface_element(v.snapshot.as_ref().unwrap(), &selected).unwrap();
                assert!(group.locked_by_self);
                assert!(
                    w.frame_snapshot()
                        .elements
                        .contains_key("chrome.edgeless_element_toolbar.unlock")
                );
                let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
                v.did_edgeless_doc_commit(undo, cx);
                let snapshot = v.snapshot.as_ref().unwrap();
                assert!(find_surface_element(snapshot, &selected).is_none());
                assert!(
                    !find_surface_element(snapshot, "shape-a")
                        .unwrap()
                        .1
                        .locked_by_self
                );
                assert!(snapshot.block("note-main").is_some());
            })
        })
        .unwrap();
    }

    #[test]
    fn canvas_pan_hides_toolbar_and_dismisses_panels_without_clearing_selection() {
        use ui::{
            KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
            MouseMoveEvent, MouseUpEvent, PlatformInput, point, px,
        };

        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        let toolbar = "chrome.edgeless_element_toolbar";
        let frame = || {
            platform.run_until_parked();
            hw.request_frame();
            app.update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
                .unwrap()
        };
        let space = || Keystroke {
            modifiers: Modifiers::default(),
            key: "space".into(),
            key_char: None,
        };
        for (button, action, panel) in [
            (
                MouseButton::Middle,
                EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Fill),
                "color_picker",
            ),
            (
                MouseButton::Left,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                "more_menu",
            ),
        ] {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    v.editor_focus.focus(w, cx);
                    v.edgeless_set_selection(["shape-a".into()], cx);
                    v.apply_edgeless_element_action(action, cx);
                })
            })
            .unwrap();
            let panel = format!("{toolbar}.{panel}");
            assert!(frame().elements.contains_key(&panel));

            if button == MouseButton::Left {
                hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: space(),
                    is_held: false,
                    prefer_character_input: false,
                }));
            }
            let start = point(px(90.0), px(490.0));
            let end = point(px(120.0), px(502.0));
            hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: start,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            assert!(!frame().elements.contains_key(toolbar), "{button:?} down");
            hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: end,
                pressed_button: Some(button),
                modifiers: Modifiers::default(),
            }));
            let during = frame();
            assert!(!during.elements.contains_key(toolbar), "{button:?} drag");
            assert!(!during.elements.contains_key(&panel));
            hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: end,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            if button == MouseButton::Left {
                hw.dispatch_input(PlatformInput::KeyUp(KeyUpEvent { keystroke: space() }));
            }
            let after = frame();
            assert!(after.elements.contains_key(toolbar), "{button:?} up");
            assert!(!after.elements.contains_key(&panel));
        }
    }

    #[test]
    fn connector_toolbar_is_compact_and_clears_adjacent_nodes_and_note_cards() {
        use std::path::PathBuf;

        use blocksuite_playground_doc::{
            read::{StrokeStyle, SurfaceElementKind},
            schema::{BlockSpec, ConnectorEndpointSpec, ParagraphType, SurfaceElementSpec},
            session::PageDocSession,
        };
        use ui::{AppContext, audit_frame_snapshot};

        use crate::theme::PlaygroundTheme;

        let overlaps = |a: ui::SnapshotRect, b: ui::SnapshotRect| {
            a.x < b.x + b.width
                && a.x + a.width > b.x
                && a.y < b.y + b.height
                && a.y + a.height > b.y
        };

        for (theme, tag) in [
            (PlaygroundTheme::Light, "light"),
            (PlaygroundTheme::Dark, "dark"),
        ] {
            let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                        cx.new(|cx| {
                            crate::PlaygroundView::with_options(
                                crate::PlaygroundOptions {
                                    mode: crate::PlaygroundMode::Edgeless,
                                    theme,
                                    ..Default::default()
                                },
                                cx,
                            )
                        })
                    })
                })
                .unwrap();
            let hw = platform.windows().into_iter().next().unwrap();

            // Seed a clean Edgeless diagram with stacked nodes and a side Note card:
            // `AppSidebar` above, `Workbench` below, a `Note` card to the right,
            // and a labeled `"Route"` connector between the two nodes.
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let mut doc = crate::DocState::new("conn-toolbar-test", 76).unwrap();
                    doc.workspace
                        .create_page(crate::HOME_PAGE_ID, "Diagram", 1)
                        .unwrap();
                    let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
                    page.add_block(
                        "root",
                        BlockSpec::Page {
                            title: "Diagram".into(),
                        },
                        None,
                        None,
                        1,
                    )
                    .unwrap();
                    page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
                        .unwrap();
                    page.add_block(
                        "note-side",
                        BlockSpec::Note {
                            xywh: Some(PageDocSession::format_xywh([460.0, 110.0, 420.0, 380.0])),
                        },
                        Some("root"),
                        None,
                        3,
                    )
                    .unwrap();
                    page.add_block(
                        "note-p1",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H1,
                            text: "Architecture Notes".into(),
                        },
                        Some("note-side"),
                        None,
                        4,
                    )
                    .unwrap();
                    page.add_surface_element(
                        "surf",
                        "node-sidebar",
                        "a0",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: PageDocSession::format_xywh([180.0, 140.0, 180.0, 72.0]),
                            seed: 1,
                            filled: true,
                            text: Some("AppSidebar".into()),
                        },
                        5,
                    )
                    .unwrap();
                    page.add_surface_element(
                        "surf",
                        "node-target",
                        "a1",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: PageDocSession::format_xywh([180.0, 310.0, 180.0, 72.0]),
                            seed: 2,
                            filled: true,
                            text: Some("Workbench".into()),
                        },
                        6,
                    )
                    .unwrap();
                    page.add_surface_element(
                        "surf",
                        "conn-route",
                        "a2",
                        SurfaceElementSpec::Connector {
                            source: ConnectorEndpointSpec::element(
                                "node-sidebar",
                                Some([0.5, 1.0]),
                            ),
                            target: ConnectorEndpointSpec::element("node-target", Some([0.5, 0.0])),
                            mode: 1,
                            seed: 3,
                            text: Some("Route".into()),
                            label_xywh: None,
                        },
                        7,
                    )
                    .unwrap();
                    v.set_document(doc, cx);
                    v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                })
            })
            .unwrap();
            hw.request_frame();

            // Select the labeled `"Route"` connector.
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.edgeless_set_selection(["conn-route".into()], cx);
                })
            })
            .unwrap();
            hw.request_frame();

            let snap = app
                .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
                .unwrap();
            let viols = audit_frame_snapshot(&snap);
            assert!(
                viols.is_empty(),
                "connector toolbar ({tag}) audit violations: {viols:#?}"
            );
            let tb = snap
                .elements
                .get("chrome.edgeless_element_toolbar")
                .expect("connector toolbar must mount")
                .bounds;
            let controls = [
                "connector_caps",
                "connector_flip",
                "connector_end",
                "connector_mode",
                "font_family",
                "text_color",
                "font_weight",
                "font_size",
                "text_align",
            ];
            let mut right = tb.x;
            for id in controls {
                let bounds = snap.elements[&format!("chrome.edgeless_element_toolbar.{id}")].bounds;
                assert!(bounds.x >= right, "out-of-order control {id}");
                right = bounds.x + bounds.width;
            }
            assert!(right <= tb.x + tb.width);
            assert!(
                snap.elements
                    .contains_key("chrome.edgeless_element_toolbar.stroke")
            );
            assert!(
                snap.elements
                    .contains_key("chrome.edgeless_element_toolbar.connector_mode")
            );
            assert!(
                snap.elements
                    .contains_key("chrome.edgeless_element_toolbar.connector_caps")
            );
            assert!(
                !snap
                    .elements
                    .contains_key("chrome.edgeless_element_toolbar.stroke_width"),
                "connector stroke width belongs inside Stroke color picker popover"
            );
            assert!(
                !snap
                    .elements
                    .contains_key("chrome.edgeless_element_toolbar.stroke_style"),
                "connector stroke style belongs inside Stroke color picker popover"
            );

            // Toolbar must NOT overlap `AppSidebar`, `Workbench`, the adjacent Note card,
            // or the selected `"Route"` connector and its label!
            let sidebar = snap.elements["edgeless.surface.node-sidebar"].bounds;
            let target = snap.elements["edgeless.surface.node-target"].bounds;
            let note = snap.elements["edgeless.note.note-side"].bounds;
            let conn = snap.elements["edgeless.surface.conn-route"].bounds;
            assert!(
                !overlaps(tb, sidebar),
                "connector toolbar ({tag}) {tb:?} must not cover AppSidebar node {sidebar:?}"
            );
            assert!(
                !overlaps(tb, target),
                "connector toolbar ({tag}) {tb:?} must not cover target node {target:?}"
            );
            assert!(
                !overlaps(tb, note),
                "connector toolbar ({tag}) {tb:?} must not overlap adjacent Note card {note:?}"
            );
            assert!(
                !overlaps(tb, conn),
                "connector toolbar ({tag}) {tb:?} must not cover selected Route connector {conn:?}"
            );

            if let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") {
                let out_dir = PathBuf::from(&dir);
                std::fs::create_dir_all(&out_dir).unwrap();
                let img = app
                    .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
                    .unwrap()
                    .expect("render_to_image failed");
                img.save(out_dir.join(format!("connector-toolbar-{tag}.png")))
                    .expect("save png failed");
            }

            // Opening Stroke color picker reveals embedded 0.27.5 line styles & widths and updates CRDT.
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.apply_edgeless_element_action(
                        EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Stroke),
                        cx,
                    );
                })
            })
            .unwrap();
            hw.request_frame();
            let pop_snap = app
                .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
                .unwrap();
            assert!(
                audit_frame_snapshot(&pop_snap).is_empty(),
                "stroke popover ({tag}) audit failed"
            );
            for key in [
                "chrome.edgeless_element_toolbar.sub.style_solid",
                "chrome.edgeless_element_toolbar.sub.style_dash",
                "chrome.edgeless_element_toolbar.sub.style_none",
                "chrome.edgeless_element_toolbar.sub.lw_2",
                "chrome.edgeless_element_toolbar.sub.lw_8",
            ] {
                assert!(
                    pop_snap.elements.contains_key(key),
                    "missing connector line-style control `{key}` in stroke popover ({tag})"
                );
            }
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.apply_edgeless_element_action(
                        EdgelessElementAction::SetStrokeStyle(StrokeStyle::Dash),
                        cx,
                    );
                    v.apply_edgeless_element_action(EdgelessElementAction::SetStrokeWidth(8.0), cx);
                })
            })
            .unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |v, _, _| {
                    let (_, el) =
                        find_surface_element(v.snapshot.as_ref().unwrap(), "conn-route").unwrap();
                    let SurfaceElementKind::Connector(c) = &el.kind else {
                        panic!("expected connector");
                    };
                    assert_eq!(c.stroke_style, StrokeStyle::Dash);
                    assert!((c.stroke_width - 8.0).abs() < 0.01);
                })
            })
            .unwrap();
        }
    }
}
