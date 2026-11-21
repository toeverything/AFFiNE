//! Bounds-sync, contrast, CRDT encoding, and group-lock tests for Edgeless element toolbar:
//! - Zero 1-frame toolbar coordinate lag after `SetFontSize`, `SetStrokeWidth`, and `ToggleLock`;
//! - 1:1 JS `getTextColor` Shape fill-to-text contrast & preservation of custom chromatic text;
//! - CRDT `{ dark, light }` encoding (`Y.Map` on blocks vs `Any::Object` on surface elements);
//! - Sequential `"Group 1"` / `"Group 2"` naming and `[Mindmap, Shape]` group/lock bounds;
//! - Corrupted fractional index filtering in `max_spatial_index` / `min_spatial_index`;
//! - Mixed `[Brush, Highlighter]` line-width guard and custom hex `Cmd+V` / `Cmd+Backspace`.

use blocksuite_playground_doc::{
    read::{ColorValue, SurfaceElementKind},
    schema::{MindmapNodeSpec, SurfaceElementSpec},
};
use ui::{
    ClipboardItem, KeyDownEvent, Keystroke, Modifiers, MouseMoveEvent, PlatformInput, point, px,
};

use super::{
    DEFAULT_PALETTES, EdgelessElementAction, ElementColorSlot, commands::min_spatial_index,
    edgeless_toolbar_tests::start_edgeless_toolbar_view, find_surface_element, max_spatial_index,
    summarize_element_toolbar,
};

fn toolbar_bounds(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<crate::PlaygroundView>,
) -> [f32; 4] {
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let el = snap
        .elements
        .get("chrome.edgeless_element_toolbar")
        .expect("chrome.edgeless_element_toolbar missing");
    [el.bounds.x, el.bounds.y, el.bounds.width, el.bounds.height]
}

fn assert_zero_drift_after_noop_mouse_move(
    platform: &std::rc::Rc<ui::HeadlessPlatform>,
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<crate::PlaygroundView>,
    hw: &ui::HeadlessWindow,
    label: &str,
) {
    hw.request_frame();
    let frame_a = toolbar_bounds(app, win);
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(12.0), px(12.0)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    platform.run_until_parked();
    hw.request_frame();
    let frame_b = toolbar_bounds(app, win);
    assert_eq!(
        frame_a, frame_b,
        "{label}: toolbar drifted between action frame {frame_a:?} and follow-up MouseMove frame {frame_b:?}"
    );
}

#[test]
fn edgeless_toolbar_same_frame_bounds_zero_drift_after_font_stroke_and_lock() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();

    // Add a standalone SurfaceText so `SetFontSize` changes its `xywh` immediately.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(50, |page| {
                    page.add_surface_element(
                        "surf",
                        "st-lag",
                        "a5",
                        SurfaceElementSpec::Text {
                            seed: 41,
                            text: "Resize Me".into(),
                            xywh: "[360,360,100,24]".into(),
                        },
                        50,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.edgeless_set_selection(["st-lag".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. `SetFontSize(64.0)` on SurfaceText updates `xywh` and toolbar bounds on the exact same frame.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::SetFontSize(64.0), cx);
        })
    })
    .unwrap();
    assert_zero_drift_after_noop_mouse_move(&platform, &app, win, &hw, "SetFontSize");

    // 2. `SetStrokeWidth(12.0)` on Shape updates toolbar on the exact same frame.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::SetStrokeWidth(12.0), cx);
        })
    })
    .unwrap();
    assert_zero_drift_after_noop_mouse_move(&platform, &app, win, &hw, "SetStrokeWidth");

    // 3. `ToggleLock` on multi-selection creates a locked Group and positions toolbar on the exact same frame.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
        })
    })
    .unwrap();
    assert_zero_drift_after_noop_mouse_move(&platform, &app, win, &hw, "ToggleLock");
}

#[test]
fn edgeless_shape_fill_contrast_matches_js_and_preserves_custom_text_color() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    let cases = [
        (
            "HeavyBlue",
            ColorValue::Single("#00277b".into()),
            ColorValue::Single("#000000".into()),
        ),
        (
            "PureBlack",
            ColorValue::Single("#000000".into()),
            ColorValue::Single("#ffffff".into()),
        ),
        (
            "ThemedBlack",
            ColorValue::Themed {
                light: "#000000".into(),
                dark: "#ffffff".into(),
            },
            ColorValue::Themed {
                light: "#ffffff".into(),
                dark: "#000000".into(),
            },
        ),
        (
            "Transparent",
            ColorValue::Single("transparent".into()),
            ColorValue::Themed {
                light: "#000000".into(),
                dark: "#ffffff".into(),
            },
        ),
    ];

    for (label, fill, expected_text) in cases {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetColor {
                        slot: ElementColorSlot::Fill,
                        color: fill.clone(),
                    },
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let (_, el) =
                    find_surface_element(v.snapshot.as_ref().unwrap(), "shape-a").unwrap();
                let SurfaceElementKind::Shape(s) = &el.kind else {
                    panic!("expected shape");
                };
                assert_eq!(s.color, expected_text, "case {label}");
            })
        })
        .unwrap();
    }

    // Set custom chromatic text color (`MediumRed` `#fb7081`), then change fill repeatedly:
    // the custom text color MUST be preserved.
    let medium_red = ColorValue::Single("#fb7081".into());
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetColor {
                    slot: ElementColorSlot::Text,
                    color: medium_red.clone(),
                },
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    for fill in [
        ColorValue::Single("#000000".into()),
        ColorValue::Single("#ffffff".into()),
        ColorValue::Single("#00277b".into()),
        ColorValue::Single("transparent".into()),
    ] {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetColor {
                        slot: ElementColorSlot::Fill,
                        color: fill,
                    },
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let (_, el) =
                    find_surface_element(v.snapshot.as_ref().unwrap(), "shape-a").unwrap();
                let SurfaceElementKind::Shape(s) = &el.kind else {
                    panic!("expected shape");
                };
                assert_eq!(
                    s.color, medium_red,
                    "custom text color must not be overwritten"
                );
            })
        })
        .unwrap();
    }
}

#[test]
fn edgeless_crdt_themed_color_encoding_group_naming_mindmap_bounds_mixed_brush_and_hex_paste() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();

    // Seed Frame, EdgelessText, Brush, Highlighter, Mindmap + child shapes, and an element with an
    // invalid legacy fractional index `"b0"` to exercise every R2 invariant in one workspace.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(60, |page| {
                    page.add_frame_with_children(
                        Some("surf"),
                        "frame-1",
                        "Frame 1",
                        "a5",
                        [40.0, 40.0, 200.0, 120.0],
                        &[],
                        60,
                    )?;
                    page.add_edgeless_text(
                        Some("surf"),
                        "et-1",
                        "et-p1",
                        "a6",
                        [40.0, 200.0, 140.0, 28.0],
                        "Hello",
                        60,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "br-mix",
                        "a7",
                        SurfaceElementSpec::Brush {
                            seed: 11,
                            points: vec![vec![0.0, 0.0, 0.5], vec![80.0, 10.0, 0.5]],
                            xywh: "[300,200,80,20]".into(),
                        },
                        60,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "hl-mix",
                        "a8",
                        SurfaceElementSpec::Highlighter {
                            seed: 12,
                            points: vec![vec![0.0, 0.0, 0.5], vec![90.0, 10.0, 0.5]],
                            xywh: "[300,240,90,20]".into(),
                        },
                        60,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "mm-root",
                        "a9",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[500,100,100,40]".into(),
                            seed: 13,
                            filled: true,
                            text: Some("Root".into()),
                        },
                        60,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "mm-child",
                        "aA",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[660,180,100,40]".into(),
                            seed: 14,
                            filled: true,
                            text: Some("Leaf".into()),
                        },
                        60,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "mm-1",
                        "aB",
                        SurfaceElementSpec::Mindmap {
                            seed: 15,
                            style: 1,
                            layout_type: 0,
                            children: vec![
                                (
                                    "mm-root".into(),
                                    MindmapNodeSpec {
                                        index: "a0".into(),
                                        parent: None,
                                        collapsed: false,
                                    },
                                ),
                                (
                                    "mm-child".into(),
                                    MindmapNodeSpec {
                                        index: "a1".into(),
                                        parent: Some("mm-root".into()),
                                        collapsed: false,
                                    },
                                ),
                            ],
                        },
                        60,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "bad-idx-shape",
                        "b0",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[20,20,40,40]".into(),
                            seed: 16,
                            filled: true,
                            text: None,
                        },
                        60,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. Spatial index filtering skips invalid `"b0"` key.
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            let max_k = max_spatial_index(snap).unwrap();
            let min_k = min_spatial_index(snap).unwrap();
            assert_ne!(max_k, "b0");
            assert!(
                blocksuite_playground_doc::fractional_index::validate_order_key(&max_k).is_ok()
            );
            assert!(
                blocksuite_playground_doc::fractional_index::validate_order_key(&min_k).is_ok()
            );
        })
    })
    .unwrap();

    // 2. CRDT `{dark, light}` encoding: nested `Y.Map` on Note/Frame/EdgelessText blocks,
    //    `Any::Object` on Surface elements (`Shape`).
    let themed = ColorValue::Themed {
        light: "#ceecff".into(),
        dark: "#004b7b".into(),
    };
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["note-main".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetColor {
                    slot: ElementColorSlot::Fill,
                    color: themed.clone(),
                },
                cx,
            );
            v.edgeless_set_selection(["frame-1".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetColor {
                    slot: ElementColorSlot::Fill,
                    color: themed.clone(),
                },
                cx,
            );
            v.edgeless_set_selection(["et-1".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetColor {
                    slot: ElementColorSlot::Stroke,
                    color: themed.clone(),
                },
                cx,
            );
            v.edgeless_set_selection(["shape-a".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetColor {
                    slot: ElementColorSlot::Fill,
                    color: DEFAULT_PALETTES[5].to_color_value(),
                },
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let update = v.page().unwrap().encode_update_v1().unwrap();
            let raw = y_octo::Doc::try_from_binary_v1_with_options(
                update,
                y_octo::DocOptions::from_identity(1, "test".into()),
            )
            .unwrap();
            let blocks = raw.get_or_create_map("blocks").unwrap();
            for (bid, prop) in [
                ("note-main", "prop:background"),
                ("frame-1", "prop:background"),
                ("et-1", "prop:color"),
            ] {
                let y_octo::Value::Map(bmap) = blocks.get(bid).unwrap() else {
                    panic!("expected block YMap for {bid}");
                };
                match bmap.get(prop).unwrap() {
                    y_octo::Value::Map(cmap) => {
                        assert_eq!(
                            cmap.get("light"),
                            Some(y_octo::Value::Any(y_octo::Any::String("#ceecff".into())))
                        );
                        assert_eq!(
                            cmap.get("dark"),
                            Some(y_octo::Value::Any(y_octo::Any::String("#004b7b".into())))
                        );
                    }
                    other => panic!("block {bid}.{prop} must be nested Y.Map, got {other:?}"),
                }
            }
            let y_octo::Value::Map(surf) = blocks.get("surf").unwrap() else {
                panic!("expected surf YMap");
            };
            let y_octo::Value::Map(prop_els) = surf.get("prop:elements").unwrap() else {
                panic!("expected prop:elements YMap");
            };
            let y_octo::Value::Map(els_val) = prop_els.get("value").unwrap() else {
                panic!("expected prop:elements.value YMap");
            };
            let y_octo::Value::Map(shape_map) = els_val.get("shape-a").unwrap() else {
                panic!("expected shape-a YMap");
            };
            assert!(
                matches!(
                    shape_map.get("fillColor"),
                    Some(y_octo::Value::Any(y_octo::Any::Object(_)))
                ),
                "surface shape fillColor must be Any::Object"
            );
        })
    })
    .unwrap();

    // 3. Mixed `[Brush, Highlighter]` selection hides line width and protects Highlighter width.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["br-mix".into(), "hl-mix".into()], cx);
            let sum = summarize_element_toolbar(
                v.snapshot.as_ref().unwrap(),
                &v.edgeless.authoring,
                v.theme,
                &v.theme.palette(),
                |id| v.can_download_blob(id),
            )
            .unwrap();
            assert!(
                !sum.has_stroke_width,
                "mixed [Brush, Highlighter] must not expose single-kind line width"
            );
            v.apply_edgeless_element_action(EdgelessElementAction::SetStrokeWidth(2.0), cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, hl) = find_surface_element(v.snapshot.as_ref().unwrap(), "hl-mix").unwrap();
            let SurfaceElementKind::Highlighter(s) = &hl.kind else {
                panic!("expected highlighter");
            };
            assert!(
                s.line_width >= 10.0,
                "Highlighter lineWidth must not be crushed to Brush 2px tier, got {}",
                s.line_width
            );
        })
    })
    .unwrap();

    // 4. Sequential Group naming (`"Group 1"`, `"Group 2"`) and `[Mindmap, Shape]` group/lock bounds.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["mm-root".into(), "shape-a".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let gid = v
                .edgeless
                .authoring
                .selection
                .iter()
                .next()
                .unwrap()
                .clone();
            let (_, g_el) = find_surface_element(v.snapshot.as_ref().unwrap(), &gid).unwrap();
            let SurfaceElementKind::Group { title, .. } = &g_el.kind else {
                panic!("expected Group");
            };
            assert_eq!(title.plain, "Group 1");
            let g_item = v
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| i.id == gid)
                .expect("locked Group painted item");
            // Must cover `mm-child` at [660, 180, 100, 40] (right = 760) as well as `shape-a`.
            assert!(
                g_item.rect.right() >= 759.0,
                "Group bounds must expand Mindmap nodes, got {:?}",
                g_item.rect
            );
        })
    })
    .unwrap();

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["br-mix".into(), "hl-mix".into()], cx);
            v.edgeless_group_selection(cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let gid = v
                .edgeless
                .authoring
                .selection
                .iter()
                .next()
                .unwrap()
                .clone();
            let (_, g_el) = find_surface_element(v.snapshot.as_ref().unwrap(), &gid).unwrap();
            let SurfaceElementKind::Group { title, .. } = &g_el.kind else {
                panic!("expected Group");
            };
            assert_eq!(title.plain, "Group 2");
        })
    })
    .unwrap();

    // 5. Custom hex input supports `Cmd+V` paste (strips `#`, filters non-hex, truncates to 6)
    //    and `Cmd+Backspace` clear.
    app.update(|cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("  #AbCdEf99!  ".into()));
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-b".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Fill),
                cx,
            );
            v.apply_edgeless_element_action(EdgelessElementAction::BeginCustomColorInput, cx);
        })
    })
    .unwrap();
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers {
                platform: true,
                ..Default::default()
            },
            key: "v".into(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(v.edgeless.authoring.custom_color_hex, "AbCdEf");
        })
    })
    .unwrap();

    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers {
                platform: true,
                ..Default::default()
            },
            key: "backspace".into(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(v.edgeless.authoring.custom_color_hex.is_empty());
        })
    })
    .unwrap();
}

/// A text button of the element toolbar is as wide as its padding, icon, and shaped label, so its
/// label never ends in an ellipsis, as BlockSuite `editor-icon-button` sizes `.label` to its text.
#[test]
fn element_toolbar_text_buttons_fit_their_labels() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();
    for (selection, button) in [
        (
            &["frame-outer"][..],
            "chrome.edgeless_element_toolbar.insert_page",
        ),
        (
            &["shape-a", "shape-b"][..],
            "chrome.edgeless_element_toolbar.frame",
        ),
        (
            &["shape-a", "shape-b"][..],
            "chrome.edgeless_element_toolbar.group",
        ),
    ] {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.set_edgeless_camera(-20.0, -200.0, 1.0, cx);
                v.edgeless_set_selection(selection.iter().map(|id| id.to_string()), cx);
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let snap = window.frame_snapshot().clone();
                let el = snap.elements.get(button).unwrap_or_else(|| {
                    let keys = snap
                        .elements
                        .keys()
                        .filter(|k| k.contains("element_toolbar"));
                    panic!("{button} missing: {:?}", keys.collect::<Vec<_>>())
                });
                let label = el.text.clone().unwrap();
                let mut font = ui::font(crate::theme::FONT_SANS);
                font.weight = ui::FontWeight::MEDIUM;
                font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
                let shaped = window.text_system().shape_line(
                    label.clone().into(),
                    px(crate::theme::TYPOGRAPHY.font_xs_px),
                    &[ui::TextRun {
                        len: label.len(),
                        font,
                        color: ui::transparent_black(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                // 4 px padding on each side, then the 20 px icon and its 2 px gap.
                let needed = 8.0 + 22.0 + f32::from(shaped.width());
                assert!(
                    el.bounds.width >= needed,
                    "{button} `{label}`: {} < {needed}",
                    el.bounds.width
                );
            })
        })
        .unwrap();
    }
}
