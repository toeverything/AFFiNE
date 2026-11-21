//! Deterministic tests and offscreen screenshot capture for Edgeless element toolbar chrome,
//! `⋮ More` menu, complete Note style panel, canvas media/embed toolbars, adjacent multi-group
//! batch ungroup indexing, hover cursor isolation, outer-corner rotation, and `300ms` quick-connect
//! ghost preview.

use std::{path::PathBuf, time::Duration};

use blocksuite_playground_doc::{
    read::{BlockContent, ConnectorMode, StrokeStyle, SurfaceElementKind},
    schema::{BlockSpec, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::{CursorStyle, Modifiers, MouseMoveEvent, PlatformInput, point, px};

use crate::theme::PlaygroundTheme;

use super::{
    AlignOp, EdgelessElementAction, ElementSubMenu, NOTE_SHADOW_PRESETS,
    QUICK_CONNECT_GHOST_DELAY_MS, QuickConnectDirection, auto_complete_arrow_center,
    edgeless_toolbar_tests::start_edgeless_toolbar_view, find_surface_element,
    summarize_element_toolbar,
};

fn maybe_save_evidence(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<crate::PlaygroundView>,
    filename: &str,
) {
    if let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") {
        let out_dir = PathBuf::from(&dir);
        std::fs::create_dir_all(&out_dir).unwrap();
        let img = app
            .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
            .unwrap()
            .expect("render_to_image failed");
        img.save(out_dir.join(filename)).expect("save png failed");
    }
}

#[test]
fn adjacent_multi_group_ungroup_preserves_monotonic_order_before_following_sibling() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();

    // Seed two adjacent groups `grp-1` ([g1-a, g1-b]) and `grp-2` ([g2-a, g2-b]) followed by `after-sib`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(100, |page| {
                    for (id, idx, x) in [
                        ("g1-a", "a1", 80.0),
                        ("g1-b", "a2", 180.0),
                        ("g2-a", "a3", 300.0),
                        ("g2-b", "a4", 400.0),
                        ("after-sib", "b5", 560.0),
                    ] {
                        page.add_surface_element(
                            "surf",
                            id.to_string(),
                            idx,
                            SurfaceElementSpec::Shape {
                                shape_type: "rect".into(),
                                xywh: PageDocSession::format_xywh([x, 500.0, 80.0, 60.0]),
                                seed: 11,
                                filled: true,
                                text: None,
                            },
                            100,
                        )?;
                    }
                    page.add_surface_element(
                        "surf",
                        "grp-1".to_string(),
                        "b1",
                        SurfaceElementSpec::Group {
                            seed: 21,
                            title: "Group 1".into(),
                            children: vec!["g1-a".into(), "g1-b".into()],
                        },
                        100,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "grp-2".to_string(),
                        "b2",
                        SurfaceElementSpec::Group {
                            seed: 22,
                            title: "Group 2".into(),
                            children: vec!["g2-a".into(), "g2-b".into()],
                        },
                        100,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.edgeless_set_selection(["grp-1".into(), "grp-2".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    let ungrouped = app
        .update(|cx| win.update(cx, |v, _, cx| v.edgeless_ungroup_selection(cx)))
        .unwrap();
    assert!(
        ungrouped,
        "batch ungroup must succeed for two adjacent groups"
    );
    hw.request_frame();

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            assert!(find_surface_element(&snap, "grp-1").is_none());
            assert!(find_surface_element(&snap, "grp-2").is_none());
            let idx = |id: &str| find_surface_element(&snap, id).unwrap().1.index.clone();
            let i1a = idx("g1-a");
            let i1b = idx("g1-b");
            let i2a = idx("g2-a");
            let i2b = idx("g2-b");
            let iafter = idx("after-sib");
            assert!(
                i1a < i1b && i1b < i2a && i2a < i2b && i2b < iafter,
                "expected strict monotonic order g1-a({i1a}) < g1-b({i1b}) < g2-a({i2a}) < g2-b({i2b}) < after-sib({iafter})"
            );
        })
    })
    .unwrap();
}

#[test]
fn shape_toolbar_36px_chrome_more_menu_add_text_and_hover_isolation() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();

    // 1. Add a textless shape and verify `Add text` appears while text controls stay hidden.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(120, |page| {
                    page.add_surface_element(
                        "surf",
                        "shape-empty".to_string(),
                        "c1",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: PageDocSession::format_xywh([120.0, 260.0, 140.0, 80.0]),
                            seed: 31,
                            filled: true,
                            text: None,
                        },
                        120,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.edgeless_set_selection(["shape-empty".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    let empty_snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        empty_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.add_text"),
        "textless shape must expose Add text button"
    );
    assert!(
        !empty_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.font_size"),
        "textless shape must hide font_size until text exists"
    );

    // 2. Select shape with text (`shape-a`), check 36px height, open `⋮ More` menu, hover Delete.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_camera(320.0, 60.0, 1.0, cx);
            v.edgeless_set_selection(["shape-a".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let bar = snap
        .elements
        .get("chrome.edgeless_element_toolbar")
        .expect("toolbar must mount");
    assert!(
        (bar.bounds.height - 36.0).abs() <= 1.5,
        "toolbar height should be 36px, got {}",
        bar.bounds.height
    );
    for key in [
        "chrome.edgeless_element_toolbar.more",
        "chrome.edgeless_element_toolbar.more_menu",
        "chrome.edgeless_element_toolbar.more.bring_to_front",
        "chrome.edgeless_element_toolbar.more.bring_forward",
        "chrome.edgeless_element_toolbar.more.send_backward",
        "chrome.edgeless_element_toolbar.more.send_to_back",
        "chrome.edgeless_element_toolbar.more.copy",
        "chrome.edgeless_element_toolbar.more.duplicate",
        "chrome.edgeless_element_toolbar.more.delete",
    ] {
        assert!(snap.elements.contains_key(key), "missing {key}");
    }

    // Hover over the toolbar rect: cursor_for_pointer must stay Arrow (no resize/grab leak).
    let bar_center = point(
        px(bar.bounds.x + bar.bounds.width * 0.5),
        px(bar.bounds.y + bar.bounds.height * 0.5),
    );
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: bar_center,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    platform.run_until_parked();
    let hover_cur = app
        .update(|cx| win.update(cx, |v, _, _| v.edgeless.authoring.hover_cursor))
        .unwrap();
    assert_eq!(
        hover_cur,
        Some(CursorStyle::Arrow),
        "toolbar must isolate canvas cursor"
    );

    // Move pointer onto Delete row in More menu for evidence screenshot.
    let del_b = snap.elements["chrome.edgeless_element_toolbar.more.delete"].bounds;
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(
            px(del_b.x + del_b.width * 0.5),
            px(del_b.y + del_b.height * 0.5),
        ),
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    platform.run_until_parked();
    hw.request_frame();
    maybe_save_evidence(&app, win, "after-shape-toolbar-more-menu.png");

    // 3. Multi-select exposes Frame, Group, Align 4x2 + Auto arrange.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::Align),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    let align_snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        align_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.frame")
    );
    assert!(
        align_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.sub.auto_arrange")
    );
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::Align(AlignOp::AutoArrange), cx);
        })
    })
    .unwrap();
}

#[test]
fn note_style_panel_exposes_six_shadows_border_radius_auto_height_and_scale() {
    assert_eq!(NOTE_SHADOW_PRESETS.len(), 6);
    assert!(
        NOTE_SHADOW_PRESETS
            .iter()
            .any(|(id, _, tok)| *id == "float" && *tok == "--affine-note-shadow-float")
    );

    let (_platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_camera(-20.0, 20.0, 1.0, cx);
            v.edgeless_set_selection(["note-main".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::NoteStyle),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    for key in [
        "chrome.edgeless_element_toolbar.note_style",
        "chrome.edgeless_element_toolbar.note_scale",
        "chrome.edgeless_element_toolbar.note_style_panel",
        "chrome.edgeless_element_toolbar.note_style.shadow.float",
        "chrome.edgeless_element_toolbar.note_style.border.solid",
        "chrome.edgeless_element_toolbar.note_style.border.dash",
        "chrome.edgeless_element_toolbar.note_style.radius.16",
        "chrome.edgeless_element_toolbar.note_style.auto_height",
    ] {
        assert!(snap.elements.contains_key(key), "missing {key}");
    }
    // Primary page-root note hides `Display in Page`.
    assert!(
        !snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.note_display"),
        "primary page-root note should hide Display in Page toggle"
    );

    // Apply Float shadow (keeps style panel open), Dash border, 16px radius, 125% scale and verify nested Y.Map CRDT props.
    let before_rect = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                v.edgeless.authoring.single_selected().unwrap().rect
            })
        })
        .unwrap();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetNoteShadow("--affine-note-shadow-float".into()),
                cx,
            );
            assert_eq!(
                v.edgeless.authoring.open_sub_menu,
                Some(ElementSubMenu::NoteStyle),
                "clicking a shadow preset must keep the Note style panel open"
            );
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetNoteBorderStyle(StrokeStyle::Dash),
                cx,
            );
            v.apply_edgeless_element_action(EdgelessElementAction::SetNoteBorderSize(6.0), cx);
            v.apply_edgeless_element_action(EdgelessElementAction::SetNoteBorderRadius(16.0), cx);
            // Without `collapsedHeight`, ToggleNoteAutoHeight is a no-op (matches BlockSuite toolbar.ts).
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleNoteAutoHeight, cx);
            v.apply_edgeless_element_action(EdgelessElementAction::SetNoteScale(1.25), cx);
            // Re-open style panel for evidence screenshot.
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::NoteStyle),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    maybe_save_evidence(&app, win, "after-note-style-panel.png");

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            let note = snap.block("note-main").unwrap();
            // Zero flat dotted keys; all style fields live inside nested `prop:edgeless` Y.Map.
            for flat in [
                "prop:edgeless.style.shadowType",
                "prop:edgeless.style.borderStyle",
                "prop:edgeless.style.borderSize",
                "prop:edgeless.style.borderRadius",
                "prop:edgeless.scale",
                "prop:edgeless.collapse",
            ] {
                assert!(
                    !note.props.contains_key(flat),
                    "note must not write flat dotted key {flat}"
                );
            }
            // Reload from V1 Yjs binary update to verify nested Y.Map round-trip.
            let v1 = v.page().unwrap().encode_update_v1().unwrap();
            let mut reloaded = PageDocSession::new("reloaded", 999).unwrap();
            reloaded.apply_remote_update_v1(&v1).unwrap();
            let rsnap = reloaded.read_page_snapshot().unwrap();
            let rnote = rsnap.block("note-main").unwrap();
            let edg = rnote
                .props
                .get("prop:edgeless")
                .and_then(|v| v.as_object())
                .expect("nested prop:edgeless map");
            let style = edg
                .get("style")
                .and_then(|v| v.as_object())
                .expect("nested prop:edgeless.style map");
            assert_eq!(
                style.get("shadowType").and_then(|v| v.as_str()),
                Some("--affine-note-shadow-float")
            );
            assert_eq!(
                style.get("borderStyle").and_then(|v| v.as_str()),
                Some("dash")
            );
            assert_eq!(style.get("borderSize").and_then(|v| v.as_f64()), Some(6.0));
            assert_eq!(
                style.get("borderRadius").and_then(|v| v.as_f64()),
                Some(16.0)
            );
            assert_eq!(edg.get("scale").and_then(|v| v.as_f64()), Some(1.25));

            let after_rect = v.edgeless.authoring.single_selected().unwrap().rect;
            assert!(
                (after_rect.w - before_rect.w * 1.25).abs() <= 2.0,
                "SetNoteScale must scale xywh width proportionally: {} -> {}",
                before_rect.w,
                after_rect.w
            );

            let sum = summarize_element_toolbar(
                &snap,
                &v.edgeless.authoring,
                PlaygroundTheme::Light,
                &PlaygroundTheme::Light.palette(),
                |id| v.can_download_blob(id),
            )
            .unwrap();
            assert_eq!(sum.note_shadow, "--affine-note-shadow-float");
            assert_eq!(sum.note_border_style, StrokeStyle::Dash);
            assert!((sum.note_border_size - 6.0).abs() < 0.01);
            assert!((sum.note_border_radius - 16.0).abs() < 0.01);
            assert!(
                sum.note_auto_height,
                "note without collapsedHeight must remain auto-height"
            );
            assert!((sum.note_scale - 1.25).abs() < 0.01);
        })
    })
    .unwrap();

    // When `collapsedHeight` is present, ToggleNoteAutoHeight toggles collapse & updates xywh.h.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(180, |page| {
                    page.set_note_edgeless_prop(
                        "note-main",
                        &["collapsedHeight"],
                        y_octo::SessionValue::Any(y_octo::Any::Float64(120.0.into())),
                        180,
                    )
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleNoteAutoHeight, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let snap = v.page_snapshot().unwrap();
            let note = snap.block("note-main").unwrap();
            assert!(super::note_collapse(note));
            let rect = super::parse_xywh(
                note.props
                    .get("prop:xywh")
                    .and_then(|v| v.as_str())
                    .unwrap(),
            )
            .unwrap();
            assert!(
                (rect.h - 150.0).abs() <= 1.0,
                "collapsed height must equal collapsedHeight * scale (120 * 1.25 = 150), got {}",
                rect.h
            );
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleNoteAutoHeight, cx);
            let snap2 = v.page_snapshot().unwrap();
            assert!(!super::note_collapse(snap2.block("note-main").unwrap()));
        })
    })
    .unwrap();
}

#[test]
fn edgeless_canvas_media_and_bookmark_toolbar_actions_and_screenshot() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(140, |page| {
                    page.add_block(
                        "bm-canvas",
                        BlockSpec::Bookmark {
                            url: "https://app.affine.pro/workspace/overview".into(),
                            title: Some("AFFiNE Workspace".into()),
                            description: Some("Knowledge base and whiteboard".into()),
                        },
                        Some("surf"),
                        None,
                        140,
                    )?;
                    page.set_block_xywh("bm-canvas", [160.0, 220.0, 360.0, 120.0], 140)?;
                    page.set_block_index("bm-canvas", "d1", 140)?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.set_edgeless_camera(80.0, 80.0, 1.0, cx);
            v.edgeless_set_selection(["bm-canvas".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    for key in [
        "chrome.edgeless_element_toolbar.media_open",
        "chrome.edgeless_element_toolbar.media_copy_link",
        "chrome.edgeless_element_toolbar.media_style",
        "chrome.edgeless_element_toolbar.media_caption",
    ] {
        assert!(snap.elements.contains_key(key), "missing {key}");
    }
    assert!(
        !snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.media_view"),
        "non-embeddable bookmark must hide Embed view toggle"
    );
    maybe_save_evidence(&app, win, "after-edgeless-media-toolbar.png");

    // Clicking Caption on an uncaptioned block opens in-place caption editor with 0 CRDT writes.
    app.update(|cx| {
        win.update(cx, |v, window, cx| {
            let rev_before = v.doc_rev;
            v.apply_edgeless_element_action(EdgelessElementAction::MediaToggleView, cx);
            assert_eq!(
                v.doc_rev, rev_before,
                "non-embeddable MediaToggleView must not mutate CRDT"
            );
            let before_v1 = v.page().unwrap().encode_update_v1().unwrap();
            super::EdgelessElementToolbarHost::edgeless_element_action(
                v,
                EdgelessElementAction::MediaCaption,
                window,
                cx,
            );
            assert_eq!(
                v.page().unwrap().encode_update_v1().unwrap(),
                before_v1,
                "MediaCaption must not write CRDT when opening empty caption"
            );
            let ed = v
                .active_caption_editor()
                .expect("inline caption editor must open");
            assert_eq!(ed.block_id, "bm-canvas");
            assert_eq!(ed.input.text, "");
            v.finish_caption_editor(crate::overlays::InlineTargetEnd::DiscardPreedit, Some(cx));

            // Seed a custom caption and verify MediaCaption opens editor preserving it with 0 writes.
            let commit = v
                .page_mut()
                .unwrap()
                .set_block_caption("bm-canvas", "Workspace Overview", 150)
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            let after_seed_v1 = v.page().unwrap().encode_update_v1().unwrap();
            super::EdgelessElementToolbarHost::edgeless_element_action(
                v,
                EdgelessElementAction::MediaCaption,
                window,
                cx,
            );
            assert_eq!(
                v.page().unwrap().encode_update_v1().unwrap(),
                after_seed_v1,
                "MediaCaption must not clear existing caption"
            );
            let ed2 = v
                .active_caption_editor()
                .expect("inline caption editor must reopen");
            assert_eq!(ed2.input.text, "Workspace Overview");
            v.finish_caption_editor(crate::overlays::InlineTargetEnd::DiscardPreedit, Some(cx));

            v.apply_edgeless_element_action(
                EdgelessElementAction::MediaSetCardStyle("vertical".into()),
                cx,
            );
        })
    })
    .unwrap();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            let bm = snap.block("bm-canvas").unwrap();
            assert!(
                !bm.props.contains_key("prop:embed"),
                "Bookmark must never receive bogus prop:embed"
            );
            assert_eq!(
                bm.props.get("prop:caption").and_then(|v| v.as_str()),
                Some("Workspace Overview")
            );
            assert_eq!(
                bm.props.get("prop:style").and_then(|v| v.as_str()),
                Some("vertical")
            );
            assert!(matches!(bm.content, BlockContent::Bookmark { .. }));
        })
    })
    .unwrap();
}

#[test]
fn quick_connect_300ms_ghost_preview_and_outer_corner_rotate_zones() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_camera(320.0, 60.0, 1.0, cx);
            v.edgeless_set_selection(["shape-a".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // Verify 4 outer-corner rotation zones exist and east quick-connect arrow center is hittable.
    let (east_pt, snap0) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let single = v.edgeless.authoring.single_selected().unwrap().clone();
                let vp_origin = point(px(0.0), px(crate::TOPBAR_HEIGHT));
                let (cx_s, cy_s) = auto_complete_arrow_center(
                    &single,
                    QuickConnectDirection::East,
                    v.edgeless.camera,
                    vp_origin,
                );
                (point(px(cx_s), px(cy_s)), w.frame_snapshot().clone())
            })
        })
        .unwrap();
    for key in [
        "edgeless.handle.rotate",
        "edgeless.handle.rotate_nw",
        "edgeless.handle.rotate_se",
        "edgeless.handle.rotate_sw",
    ] {
        assert!(snap0.elements.contains_key(key), "missing {key}");
    }
    assert!(
        !snap0
            .elements
            .contains_key("edgeless.auto_complete.ghost_preview"),
        "ghost preview must not appear before hover"
    );

    // Hover East arrow -> cursor is PointingHand, no ghost preview yet (< 300ms).
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: east_pt,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    platform.run_until_parked();
    hw.request_frame();
    let (cur_hover, snap_early) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                (
                    v.edgeless.authoring.hover_cursor,
                    w.frame_snapshot().clone(),
                )
            })
        })
        .unwrap();
    assert_eq!(cur_hover, Some(CursorStyle::PointingHand));
    assert!(
        !snap_early
            .elements
            .contains_key("edgeless.auto_complete.ghost_preview"),
        "ghost preview must wait 300ms"
    );

    // Advance deterministic test clock by 300ms -> ghost preview renders!
    platform.advance_clock(Duration::from_millis(
        QUICK_CONNECT_GHOST_DELAY_MS as u64 + 10,
    ));
    platform.run_until_parked();
    hw.request_frame();
    let snap_ghost = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap_ghost
            .elements
            .contains_key("edgeless.auto_complete.ghost_preview"),
        "ghost preview must render after 300ms deterministic dwell"
    );
    maybe_save_evidence(&app, win, "after-quick-connect-ghost-preview.png");

    // Moving pointer away clears ghost preview immediately.
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(16.0), px(crate::TOPBAR_HEIGHT + 16.0)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    platform.run_until_parked();
    hw.request_frame();
    let snap_cleared = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        !snap_cleared
            .elements
            .contains_key("edgeless.auto_complete.ghost_preview"),
        "ghost preview must clear immediately on pointer leave"
    );

    // Quick-connect click creates an Orthogonal connector with auto-ports (position: None).
    let created = app
        .update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_quick_connect_click("shape-a", QuickConnectDirection::East, cx)
            })
        })
        .unwrap();
    let (_, conn_id) = created.expect("quick connect click must create shape and connector");
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            let (_, conn_el) = find_surface_element(&snap, &conn_id).unwrap();
            match &conn_el.kind {
                SurfaceElementKind::Connector(c) => {
                    assert_eq!(c.mode, ConnectorMode::Orthogonal);
                    assert_eq!(c.source.position, None);
                    assert_eq!(c.target.position, None);
                }
                other => panic!("expected Connector, got {other:?}"),
            }
        })
    })
    .unwrap();
}
