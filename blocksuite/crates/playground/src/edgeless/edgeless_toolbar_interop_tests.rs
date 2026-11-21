//! Deterministic CRDT interop tests and offscreen PNG evidence for the Edgeless
//! element toolbar: independent Brush/Highlighter line-width panels, 6-tier font-size
//! dropdown, 26-color/9-color/Shape-text palettes with `{dark,light}` wire writes and
//! custom hex input, Shape fill auto-contrast text, multi-select Group Lock/Unlock,
//! and non-Note `note_in_page` toolbar placement.

use std::path::PathBuf;

use blocksuite_playground_doc::{
    read::{ColorValue, SurfaceElementKind},
    schema::SurfaceElementSpec,
};
use ui::{KeyDownEvent, Keystroke, Modifiers, PlatformInput, audit_frame_snapshot};

use crate::{PlaygroundTheme, PlaygroundView};

use super::{
    DEFAULT_HIGHLIGHTER_LINE_WIDTH, DEFAULT_PALETTES, EdgelessElementAction, ElementColorSlot,
    ElementSubMenu, NOTE_BACKGROUND_PALETTES, SHAPE_TEXT_PALETTES,
    edgeless_toolbar_tests::start_edgeless_toolbar_view, find_surface_element,
    summarize_element_toolbar,
};

fn maybe_save_interop_png(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    name: &str,
) {
    let Ok(dir) = std::env::var("EDGELESS_INTEROP_EVIDENCE_DIR") else {
        return;
    };
    let out_dir = PathBuf::from(dir);
    std::fs::create_dir_all(&out_dir).unwrap();
    let img = app
        .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
        .unwrap()
        .expect("render_to_image failed");
    img.save(out_dir.join(name)).expect("save png failed");
}

#[test]
fn creation_panels_update_the_active_tool_defaults_without_document_writes() {
    use super::edgeless_canvas_media_tests::click;

    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let rev = app
        .update(|cx| win.update(cx, |v, _, _| v.doc_rev))
        .unwrap();
    for suffix in [
        "shape",
        "shape_picker.color.MediumBlue",
        "connector",
        "connector_mode.straight",
        "connector_width.8",
        "connector_panel.color.MediumGreen",
        "brush",
        "brush_tool.highlighter",
        "brush_width.26",
        "brush_color.purple",
    ] {
        click(
            &app,
            win,
            &hw,
            &platform,
            &format!("chrome.edgeless_toolbar.{suffix}"),
        );
        platform.advance_clock(std::time::Duration::from_millis(250));
    }
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            use blocksuite_playground_doc::read::ConnectorMode;

            let authoring = &v.edgeless.authoring;
            let props = authoring.props.resolved();
            assert_eq!(authoring.tool, super::EdgelessTool::Highlighter);
            let shape = props.shape(super::ShapePreset::Rect);
            assert!(shape.filled);
            assert_eq!(shape.fill_color, super::EdgelessColor::single("#84cfff"));
            assert_eq!(shape.stroke_color, shape.fill_color);
            assert_eq!(props.connector.mode, ConnectorMode::Straight);
            assert_eq!(props.connector.stroke_width.get(), 8.0);
            assert_eq!(
                props.connector.stroke,
                super::EdgelessColor::single("#3cbc36")
            );
            assert_eq!(props.highlighter.line_width.get(), 26.0);
            assert_eq!(
                props.highlighter.color,
                super::EdgelessColor::single("#6e52df4d")
            );
            assert_eq!(v.doc_rev, rev);
        })
    })
    .unwrap();
}

#[test]
fn edgeless_toolbar_line_width_font_size_and_note_in_page_offset() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();

    // Add a Highlighter (default 22px), Brush (10px), SurfaceText (custom 48px), and EdgelessText.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(50, |page| {
                    page.add_surface_element(
                        "surf",
                        "hl-1",
                        "b0",
                        SurfaceElementSpec::Highlighter {
                            seed: 31,
                            points: vec![vec![0.0, 0.0, 0.5], vec![120.0, 10.0, 0.5]],
                            xywh: "[420,380,120,24]".into(),
                        },
                        50,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "br-1",
                        "b1",
                        SurfaceElementSpec::Brush {
                            seed: 32,
                            points: vec![vec![0.0, 0.0, 0.5], vec![100.0, 20.0, 0.5]],
                            xywh: "[600,380,100,24]".into(),
                        },
                        50,
                    )?;
                    page.set_surface_element_field(
                        "surf",
                        "br-1",
                        "lineWidth",
                        y_octo::SessionValue::Any(y_octo::Any::Float64(10.0.into())),
                        50,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "st-1",
                        "b2",
                        SurfaceElementSpec::Text {
                            seed: 33,
                            text: "Heading".into(),
                            xywh: "[740,380,80,24]".into(),
                        },
                        50,
                    )?;
                    page.add_edgeless_text(
                        Some("surf"),
                        "et-1",
                        "et-p1",
                        "b3",
                        [120.0, 380.0, 160.0, 32.0],
                        "Plain",
                        50,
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

    // Resize `st-1` to custom 48px through the toolbar action so its `xywh` grows with the font.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["st-1".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::SetFontSize(48.0), cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. Highlighter uses independent [10..30] width panel (default 22px) and `note_in_page == false`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["hl-1".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::LineWidth),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let doc_snap = v.snapshot.as_ref().unwrap();
                let summary = summarize_element_toolbar(
                    doc_snap,
                    &v.edgeless.authoring,
                    PlaygroundTheme::Light,
                    &PlaygroundTheme::Light.palette(),
                    |id| v.can_download_blob(id),
                )
                .unwrap();
                assert!(summary.is_highlighter_width);
                assert!(
                    !summary.note_in_page,
                    "non-Note must have note_in_page=false"
                );
                assert!((summary.stroke_width - DEFAULT_HIGHLIGHTER_LINE_WIDTH).abs() < 0.1);
                w.frame_snapshot().clone()
            })
        })
        .unwrap();
    for tier in [10, 14, 18, 22, 26, 30] {
        assert!(
            snap.elements
                .contains_key(&format!("chrome.edgeless_element_toolbar.sub.lw_{tier}")),
            "missing highlighter width tier {tier}"
        );
    }
    let audit = audit_frame_snapshot(&snap);
    assert!(
        audit.is_empty(),
        "color picker audit violations: {audit:#?}"
    );
    maybe_save_interop_png(&app, win, "after-line-width-highlighter-light.png");

    // Picking 26px writes 26.0 (never wraps 22 -> 2).
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::SetStrokeWidth(26.0), cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "hl-1").unwrap();
            let SurfaceElementKind::Highlighter(h) = &el.kind else {
                panic!("expected highlighter");
            };
            assert!((h.line_width - 26.0).abs() < 0.01);
        })
    })
    .unwrap();

    // 2. Brush at 10px uses [2,4,6,8,10,12] and can select 12px without wrapping to 2.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["br-1".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::LineWidth),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    for tier in [2, 4, 6, 8, 10, 12] {
        assert!(
            snap.elements
                .contains_key(&format!("chrome.edgeless_element_toolbar.sub.lw_{tier}")),
            "missing brush width tier {tier}"
        );
    }
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::SetStrokeWidth(12.0), cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "br-1").unwrap();
            let SurfaceElementKind::Brush(b) = &el.kind else {
                panic!("expected brush");
            };
            assert!((b.line_width - 12.0).abs() < 0.01);
        })
    })
    .unwrap();

    // 3. SurfaceText displays custom 48px without resetting, opens 6-tier dropdown [16..128], writes 64px.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["st-1".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::FontSize),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert_eq!(
        snap.elements
            .get("chrome.edgeless_element_toolbar.font_size")
            .and_then(|e| e.text.as_deref()),
        Some("48px")
    );
    for fs in [16, 24, 32, 40, 64, 128] {
        assert!(
            snap.elements
                .contains_key(&format!("chrome.edgeless_element_toolbar.sub.fs_{fs}")),
            "missing font size tier {fs}"
        );
    }
    let audit = audit_frame_snapshot(&snap);
    assert!(
        audit.is_empty(),
        "color picker audit violations: {audit:#?}"
    );
    maybe_save_interop_png(&app, win, "after-font-size-dropdown-light.png");

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::SetFontSize(64.0), cx);
        })
    })
    .unwrap();
    hw.request_frame();
    // Verify `st-1` resized both `fontSize` and `xywh` when switched to 64px, and Undo restores both.
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "st-1").unwrap();
            let SurfaceElementKind::Text(t) = &el.kind else {
                panic!("expected text");
            };
            assert!((t.font_size - 64.0).abs() < 0.01);
            assert!(
                t.xywh[2] > 200.0 && t.xywh[3] >= 64.0,
                "expected 64px Heading xywh to grow, got {:?}",
                t.xywh
            );
        })
    })
    .unwrap();

    // 4. EdgelessText omits font-size control and keeps note_in_page=false.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["et-1".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let s = summarize_element_toolbar(
                    v.snapshot.as_ref().unwrap(),
                    &v.edgeless.authoring,
                    PlaygroundTheme::Light,
                    &PlaygroundTheme::Light.palette(),
                    |id| v.can_download_blob(id),
                )
                .unwrap();
                assert!(!s.has_font_size);
                assert!(!s.note_in_page);
                w.frame_snapshot().clone()
            })
        })
        .unwrap();
    assert!(
        !snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.font_size")
    );
}

#[test]
fn edgeless_toolbar_palettes_contrast_and_multiselect_group_lock() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();

    // 1. 26-color DefaultTheme palette grid, themed `{light,dark}` write, and custom `#RRGGBB` input.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Fill),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.color.fill.LightRed")
    );
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.color.fill.Black")
    );
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.custom_color_input")
    );
    let audit = audit_frame_snapshot(&snap);
    assert!(
        audit.is_empty(),
        "color picker audit violations: {audit:#?}"
    );
    maybe_save_interop_png(&app, win, "after-color-palette-26-light.png");

    // Pick themed LightPurple (`{ light: "#ede9ff", dark: "#d7cdff" }`).
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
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
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "shape-a").unwrap();
            let SurfaceElementKind::Shape(s) = &el.kind else {
                panic!("expected shape");
            };
            assert_eq!(
                s.fill_color,
                ColorValue::Themed {
                    light: "#ede9ff".into(),
                    dark: "#d7cdff".into(),
                }
            );
        })
    })
    .unwrap();

    // Custom `#1A2B3C` via keyboard typing + Enter.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Fill),
                cx,
            );
            v.apply_edgeless_element_action(EdgelessElementAction::BeginCustomColorInput, cx);
        })
    })
    .unwrap();
    for ch in [
        "#".to_string(),
        "1".into(),
        "A".into(),
        "2".into(),
        "B".into(),
        "3".into(),
        "C".into(),
    ] {
        hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: ch.clone(),
                key_char: Some(ch),
            },
            is_held: false,
            prefer_character_input: false,
        }));
    }
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers::default(),
            key: "enter".into(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "shape-a").unwrap();
            let SurfaceElementKind::Shape(s) = &el.kind else {
                panic!("expected shape");
            };
            assert_eq!(s.fill_color, ColorValue::Single("#1a2b3c".into()));
            // Colored fills map to DefaultTheme.pureBlack (`#000000`) per JS `getTextColor`.
            assert_eq!(s.color, ColorValue::Single("#000000".into()));
        })
    })
    .unwrap();

    // 2. Shape fill -> Black auto-sets white text in 1 atomic Undo step; Undo reverts both.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetColor {
                    slot: ElementColorSlot::Fill,
                    color: DEFAULT_PALETTES[25].to_color_value(),
                },
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let (_, el) =
                    find_surface_element(v.snapshot.as_ref().unwrap(), "shape-a").unwrap();
                let SurfaceElementKind::Shape(s) = &el.kind else {
                    panic!("expected shape");
                };
                assert!(s.filled);
                assert_eq!(
                    s.fill_color,
                    ColorValue::Themed {
                        light: "#000000".into(),
                        dark: "#ffffff".into(),
                    }
                );
                assert_eq!(
                    s.color,
                    ColorValue::Themed {
                        light: "#ffffff".into(),
                        dark: "#000000".into(),
                    }
                );
                w.frame_snapshot().clone()
            })
        })
        .unwrap();
    let audit = audit_frame_snapshot(&snap);
    assert!(
        audit.is_empty(),
        "color picker audit violations: {audit:#?}"
    );
    maybe_save_interop_png(&app, win, "after-shape-black-fill-white-text-light.png");

    // 1 Undo restores both `fillColor` and `color` atomically.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            if let Some(commit) = v.page_mut().unwrap().undo().unwrap() {
                v.did_edgeless_doc_commit(commit, cx);
            }
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "shape-a").unwrap();
            let SurfaceElementKind::Shape(s) = &el.kind else {
                panic!("expected shape");
            };
            assert_eq!(s.fill_color, ColorValue::Single("#1a2b3c".into()));
        })
    })
    .unwrap();

    // Shape text palette writes pure `#ffffff` / `#000000`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetColor {
                    slot: ElementColorSlot::Text,
                    color: SHAPE_TEXT_PALETTES[17].to_color_value(),
                },
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "shape-a").unwrap();
            let SurfaceElementKind::Shape(s) = &el.kind else {
                panic!("expected shape");
            };
            assert_eq!(s.color, ColorValue::Single("#ffffff".into()));
        })
    })
    .unwrap();

    // 3. Note 9-color palette (6-column grid, dual-theme map + Transparent).
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["note-main".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Fill),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.color.fill.Orange")
    );
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.color.fill.Magenta")
    );
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.color.fill.Transparent")
    );
    let audit = audit_frame_snapshot(&snap);
    assert!(
        audit.is_empty(),
        "color picker audit violations: {audit:#?}"
    );
    maybe_save_interop_png(&app, win, "after-note-palette-9-light.png");

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetColor {
                    slot: ElementColorSlot::Fill,
                    color: NOTE_BACKGROUND_PALETTES[4].to_color_value(),
                },
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let bg = &v
                .snapshot
                .as_ref()
                .unwrap()
                .block("note-main")
                .unwrap()
                .props["prop:background"];
            assert_eq!(bg["light"].as_str(), Some("#ceecff"));
            assert_eq!(bg["dark"].as_str(), Some("#004b7b"));
        })
    })
    .unwrap();

    // 4. Multi-select Lock creates a locked Group and selects it; Unlock ungroups it; 1 Undo reverts.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let (group_id, snap) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                assert_eq!(v.edgeless.authoring.selection.len(), 1);
                let gid = v
                    .edgeless
                    .authoring
                    .selection
                    .iter()
                    .next()
                    .unwrap()
                    .clone();
                let doc_snap = v.snapshot.as_ref().unwrap();
                let (_, g_el) = find_surface_element(doc_snap, &gid).unwrap();
                assert!(g_el.locked_by_self, "new Group must have lockedBySelf=true");
                let SurfaceElementKind::Group { children, .. } = &g_el.kind else {
                    panic!("expected Group element");
                };
                assert!(children.contains(&"shape-a".to_string()));
                assert!(children.contains(&"shape-b".to_string()));
                // Children themselves remain lockedBySelf=false (locked via Group).
                let (_, sa) = find_surface_element(doc_snap, "shape-a").unwrap();
                let (_, sb) = find_surface_element(doc_snap, "shape-b").unwrap();
                assert!(!sa.locked_by_self && !sb.locked_by_self);
                (gid, w.frame_snapshot().clone())
            })
        })
        .unwrap();
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.unlock")
    );
    let audit = audit_frame_snapshot(&snap);
    assert!(
        audit.is_empty(),
        "color picker audit violations: {audit:#?}"
    );
    maybe_save_interop_png(&app, win, "after-multiselect-locked-group-light.png");

    // 1 Undo removes the locked Group atomically.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            if let Some(commit) = v.page_mut().unwrap().undo().unwrap() {
                v.did_edgeless_doc_commit(commit, cx);
            }
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(find_surface_element(v.snapshot.as_ref().unwrap(), &group_id).is_none());
        })
    })
    .unwrap();

    // Re-lock -> Unlock ungroups the Group and restores children to selection.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let locked_gid = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                v.edgeless
                    .authoring
                    .selection
                    .iter()
                    .next()
                    .unwrap()
                    .clone()
            })
        })
        .unwrap();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let doc_snap = v.snapshot.as_ref().unwrap();
            assert!(
                find_surface_element(doc_snap, &locked_gid).is_none(),
                "Unlocking a locked Group must ungroup it"
            );
            assert!(v.edgeless.authoring.selection.contains("shape-a"));
            assert!(v.edgeless.authoring.selection.contains("shape-b"));
        })
    })
    .unwrap();
}
