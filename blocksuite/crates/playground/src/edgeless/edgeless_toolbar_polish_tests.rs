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
    AlignOp, EdgelessElementAction, ElementSubMenu, QUICK_CONNECT_GHOST_DELAY_MS,
    QuickConnectDirection, auto_complete_arrow_center,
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
    for (id, label) in [
        ("frame", "Frame"),
        ("group", "Group"),
        ("align", "Align objects"),
    ] {
        let button = &align_snap.elements[&format!("chrome.edgeless_element_toolbar.{id}")];
        assert_eq!(button.text.as_deref(), Some(label));
        assert!(button.interactive);
    }
    let button = |id| &align_snap.elements[&format!("chrome.edgeless_element_toolbar.sub.{id}")];
    for (top, bottom) in [
        ("left", "top"),
        ("center_h", "center_v"),
        ("right", "bottom"),
        ("dist_h", "dist_v"),
    ] {
        assert_eq!(button(top).bounds.x, button(bottom).bounds.x);
        assert_eq!(button(top).bounds.width, 24.0);
        assert_eq!(button(bottom).bounds.y - button(top).bounds.y, 32.0);
    }
    for (id, label) in [
        ("auto_arrange", "Auto arrange"),
        ("auto_resize", "Resize & Align"),
    ] {
        assert_eq!(button(id).text.as_deref(), Some(label));
        assert!(button(id).interactive);
    }
    assert_eq!(button("auto_arrange").bounds.x, button("left").bounds.x);
    assert_eq!(button("auto_resize").bounds.x, button("center_h").bounds.x);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::Align(AlignOp::AutoArrange), cx);
        })
    })
    .unwrap();
}

#[cfg(test)]
mod toolbar_icon_and_align_tests {
    use blocksuite_playground_doc::read::PageSnapshot;
    use y_octo::{Any, SessionValue};

    use super::*;

    #[test]
    fn other_headings_slash_row_uses_the_right_chevron_in_both_themes() {
        use crate::{PlaygroundMode, overlays::OverlayEvent};

        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.set_mode_immediate(PlaygroundMode::Page, cx);
                    view.set_theme(theme, cx);
                })
            })
            .unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.dispatch_overlay(
                        OverlayEvent::OpenSlashMenu {
                            block_id: "note-p1".into(),
                            utf16_offset: 0,
                        },
                        window,
                        cx,
                    );
                })
            })
            .unwrap();
            platform.advance_clock(Duration::from_millis(200));
            platform.run_until_parked();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let frame = window.frame_snapshot();
                    let row = &frame.elements["overlay.slash_menu.item.other_headings"];
                    let chevron = &frame.elements["overlay.slash_menu.item.other_headings.chevron"];
                    assert_eq!(chevron.text.as_deref(), Some("ArrowRightSmallIcon"));
                    assert_eq!(chevron.bounds.width, 16.0);
                    assert!(chevron.bounds.x > row.bounds.x + row.bounds.width / 2.0);
                    assert!(
                        chevron.bounds.x + chevron.bounds.width <= row.bounds.x + row.bounds.width
                    );
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn narrow_selection_toolbar_keeps_group_controls_on_one_row_and_opens_alignment() {
        use super::super::{
            edgeless_canvas_media_tests::{click, frame},
            edgeless_toolbar_tests::start_edgeless_toolbar_view_sized,
        };

        let (platform, app, win, hw) = start_edgeless_toolbar_view_sized(320, 700);
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_edgeless_camera(-10.0, -60.0, 0.35, cx);
                view.edgeless_set_selection(["shape-a", "shape-b"].map(str::to_owned), cx);
            })
        })
        .unwrap();
        let snapshot = frame(&app, win, &hw);
        let first_button = &snapshot.elements["chrome.edgeless_element_toolbar.frame"];
        for id in ["group", "align", "more"] {
            let button = &snapshot.elements[&format!("chrome.edgeless_element_toolbar.{id}")];
            assert_eq!(button.bounds.y, first_button.bounds.y);
            assert!(button.bounds.x + button.bounds.width <= 320.0);
        }
        click(
            &app,
            win,
            &hw,
            &platform,
            "chrome.edgeless_element_toolbar.align",
        );
        let snapshot = frame(&app, win, &hw);
        let panel = &snapshot.elements["chrome.edgeless_element_toolbar.sub_menu"];
        assert!(panel.bounds.x >= 0.0 && panel.bounds.x + panel.bounds.width <= 320.0);
        click(
            &app,
            win,
            &hw,
            &platform,
            "chrome.edgeless_element_toolbar.sub.auto_resize",
        );
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                let snap = view.page_snapshot().unwrap();
                for id in ["shape-a", "shape-b"] {
                    let SurfaceElementKind::Shape(shape) =
                        &find_surface_element(snap, id).unwrap().1.kind
                    else {
                        panic!("expected a shape");
                    };
                    assert!((shape.xywh[3] - 200.0).abs() < 0.001);
                }
            })
        })
        .unwrap();
    }

    #[test]
    fn auto_resize_moves_free_connectors_and_scales_brush_points_in_one_undo_step() {
        use blocksuite_playground_doc::schema::ConnectorEndpointSpec;

        let (_, app, win, hw) = start_edgeless_toolbar_view();
        let ids = [
            "shape-a",
            "free",
            "bound",
            "brush",
            "highlighter",
            "brush-vertical",
        ];
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(100, |page| {
                        for (id, index, target) in [
                            ("free", "b1", ConnectorEndpointSpec::point(310.0, 510.0)),
                            (
                                "bound",
                                "b2",
                                ConnectorEndpointSpec::element("shape-a", Some([0.5, 0.5])),
                            ),
                        ] {
                            page.add_surface_element(
                                "surf",
                                id,
                                index,
                                SurfaceElementSpec::Connector {
                                    mode: 0,
                                    seed: 5,
                                    source: ConnectorEndpointSpec::point(260.0, 460.0),
                                    target,
                                    text: None,
                                    label_xywh: None,
                                },
                                100,
                            )?;
                            page.set_surface_element_field(
                                "surf",
                                id,
                                "xywh",
                                SessionValue::Any(Any::String("[260,460,50,50]".into())),
                                100,
                            )?;
                        }
                        // Thick brush (`lineWidth = 12`, `half = 6`, inner span `30x60`, xywh `42x72`).
                        page.add_surface_element(
                            "surf",
                            "brush",
                            "b3",
                            SurfaceElementSpec::Brush {
                                seed: 6,
                                points: vec![
                                    vec![6.0, 6.0, 0.25],
                                    vec![21.0, 36.0, 0.5],
                                    vec![36.0, 66.0, 0.7],
                                ],
                                xywh: "[180,320,42,72]".into(),
                            },
                            100,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "brush",
                            "lineWidth",
                            SessionValue::Any(Any::from(12.0)),
                            100,
                        )?;
                        // Highlighter (`lineWidth = 22`, `half = 11`, inner span `30x60`, xywh `52x82`).
                        page.add_surface_element(
                            "surf",
                            "highlighter",
                            "b4",
                            SurfaceElementSpec::Highlighter {
                                seed: 7,
                                points: vec![vec![11.0, 11.0, 0.25], vec![41.0, 71.0, 0.7]],
                                xywh: "[380,340,52,82]".into(),
                            },
                            100,
                        )?;
                        // Degenerate vertical stroke (`old_w == lineWidth = 12`, zero inner width, 2D points).
                        page.add_surface_element(
                            "surf",
                            "brush-vertical",
                            "b5",
                            SurfaceElementSpec::Brush {
                                seed: 8,
                                points: vec![vec![6.0, 6.0], vec![6.0, 66.0]],
                                xywh: "[460,340,12,72]".into(),
                            },
                            100,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "brush-vertical",
                            "lineWidth",
                            SessionValue::Any(Any::from(12.0)),
                            100,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
                view.edgeless_set_selection(ids.map(str::to_owned), cx);
            })
        })
        .unwrap();
        hw.request_frame();
        let props = |view: &crate::PlaygroundView| {
            let snap = view.page_snapshot().unwrap();
            ids.map(|id| find_surface_element(snap, id).unwrap().1.clone())
        };
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let before = props(view);
                let original = view.edgeless.authoring.painted_items.clone();
                assert!(view.edgeless_align_selection(AlignOp::AutoResize, cx));
                let after = props(view);
                assert_eq!(after[2], before[2]);
                let (SurfaceElementKind::Connector(free), SurfaceElementKind::Connector(moved)) =
                    (&before[1].kind, &after[1].kind)
                else {
                    panic!("expected free connector");
                };
                let [x, y] = free.source.position.unwrap();
                let [nx, ny] = moved.source.position.unwrap();
                let (dx, dy) = (nx - x, ny - y);
                assert!(dx.hypot(dy) > 10.0);
                let [tx, ty] = free.target.position.unwrap();
                assert_eq!(moved.target.position, Some([tx + dx, ty + dy]));
                let old_xywh: [f64; 4] =
                    serde_json::from_str(before[1].props["xywh"].as_str().unwrap()).unwrap();
                let new_xywh: [f64; 4] =
                    serde_json::from_str(after[1].props["xywh"].as_str().unwrap()).unwrap();
                assert!((new_xywh[0] - old_xywh[0] - dx).abs() < 0.0051);
                assert!((new_xywh[1] - old_xywh[1] - dy).abs() < 0.0051);
                assert_eq!(new_xywh[2..], old_xywh[2..]);

                let stroke =
                    |element: &blocksuite_playground_doc::read::SurfaceElement| match &element.kind
                    {
                        SurfaceElementKind::Brush(stroke)
                        | SurfaceElementKind::Highlighter(stroke) => stroke.clone(),
                        _ => panic!("expected a stroke"),
                    };
                for (index, id, check_right_edge) in [
                    (3, "brush", true),
                    (4, "highlighter", true),
                    (5, "brush-vertical", false),
                ] {
                    let old = stroke(&before[index]);
                    let new = stroke(&after[index]);
                    let factor = 200.0 / old.xywh[3];
                    assert!(
                        (new.xywh[2] - old.xywh[2] * factor).abs() < 0.0051,
                        "{id} width"
                    );
                    assert!((new.xywh[3] - 200.0).abs() < 0.0051, "{id} height");
                    assert_eq!(new.simulated_pressure, old.simulated_pressure, "{id}");
                    let half = old.line_width * 0.5;
                    let old_inner_w = (old.xywh[2] - old.line_width).max(1.0);
                    let old_inner_h = (old.xywh[3] - old.line_width).max(1.0);
                    let new_inner_w = (new.xywh[2] - old.line_width).max(1.0);
                    let new_inner_h = (new.xywh[3] - old.line_width).max(1.0);
                    for (old_pt, new_pt) in old.points.iter().zip(&new.points) {
                        assert!(
                            new_pt[0].is_finite() && new_pt[1].is_finite(),
                            "{id} point must stay finite: {new_pt:?}"
                        );
                        let expected_x = new_inner_w * ((old_pt[0] - half) / old_inner_w) + half;
                        let expected_y = new_inner_h * ((old_pt[1] - half) / old_inner_h) + half;
                        assert!(
                            (new_pt[0] - expected_x).abs() < 0.0051,
                            "{id} x: got {}, expected {expected_x}",
                            new_pt[0]
                        );
                        assert!(
                            (new_pt[1] - expected_y).abs() < 0.0051,
                            "{id} y: got {}, expected {expected_y}",
                            new_pt[1]
                        );
                        assert_eq!(new_pt[2], old_pt[2], "{id} pressure");
                    }
                    // Endpoints stay flush with `[half, xywh - half]` envelope.
                    let first = new.points.first().unwrap();
                    let last = new.points.last().unwrap();
                    assert!((first[0] - half).abs() < 0.0051, "{id} min x inset");
                    assert!((first[1] - half).abs() < 0.0051, "{id} min y inset");
                    assert!(
                        (last[1] - (new.xywh[3] - half)).abs() < 0.0051,
                        "{id} max y inset"
                    );
                    if check_right_edge {
                        assert!(
                            (last[0] - (new.xywh[2] - half)).abs() < 0.0051,
                            "{id} max x inset"
                        );
                    } else {
                        assert!((last[0] - half).abs() < 0.0051, "{id} degenerate x");
                    }

                    // Immediate `next_painted.polyline` matches the scaled stroke points.
                    let painted = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == id)
                        .unwrap();
                    assert_eq!(
                        painted.polyline.len(),
                        new.points.len(),
                        "{id} polyline len"
                    );
                    for (&(px, py), pt) in painted.polyline.iter().zip(&new.points) {
                        assert!(
                            (f64::from(px) - (new.xywh[0] + pt[0])).abs() < 0.02,
                            "{id} polyline x"
                        );
                        assert!(
                            (f64::from(py) - (new.xywh[1] + pt[1])).abs() < 0.02,
                            "{id} polyline y"
                        );
                    }
                }

                let old_free = original.iter().find(|item| item.id == "free").unwrap();
                let new_free = view
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == "free")
                    .unwrap();
                assert!(!old_free.polyline.is_empty());
                for (&(x, y), &(nx, ny)) in old_free.polyline.iter().zip(&new_free.polyline) {
                    assert!((nx - new_free.rect.x - (x - old_free.rect.x)).abs() < 0.001);
                    assert!((ny - new_free.rect.y - (y - old_free.rect.y)).abs() < 0.001);
                }
                view.history(false, window, cx).unwrap();
                assert_eq!(props(view), before);
            })
        })
        .unwrap();
    }

    #[test]
    fn auto_resize_changes_style_card_frames_and_preserves_scale_properties() {
        const BOOKMARK: &str = "bookmark";
        const LINKED: &str = "linked";
        const PEER: &str = "unselected-card";
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(100, |page| {
                        let bookmark = BlockSpec::Bookmark {
                            url: "https://example.com".into(),
                            title: Some("Project brief".into()),
                            description: None,
                        };
                        let linked = BlockSpec::EmbedLinkedDoc {
                            page_id: "other-page".into(),
                            style: "vertical".into(),
                            caption: String::new(),
                        };
                        for (id, spec, frame) in [
                            (BOOKMARK, bookmark, [340.0, 420.0, 320.0, 108.0]),
                            (LINKED, linked.clone(), [690.0, 420.0, 364.0, 390.0]),
                            (PEER, linked, [220.0, 760.0, 364.0, 390.0]),
                        ] {
                            page.add_block(id, spec, Some("surf"), None, 100)?;
                            page.set_block_xywh(id, frame, 100)?;
                        }
                        page.set_block_prop(
                            BOOKMARK,
                            "prop:scale",
                            SessionValue::Any(Any::from(1.25)),
                            100,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
                view.edgeless_set_selection([BOOKMARK, LINKED].map(str::to_owned), cx);
            })
        })
        .unwrap();

        let values = |view: &crate::PlaygroundView| {
            let snapshot = view.page_snapshot().unwrap();
            [BOOKMARK, LINKED, PEER].map(|id| {
                let node = snapshot.block(id).unwrap();
                let xywh: [f64; 4] =
                    serde_json::from_str(node.props["prop:xywh"].as_str().unwrap()).unwrap();
                (xywh, node.props.get("prop:scale").cloned())
            })
        };
        hw.request_frame();
        let (before, resized) = app
            .update(|cx| {
                win.update(cx, |view, _, cx| {
                    let before = values(view);
                    assert_eq!(before[0].1, Some(serde_json::json!(1.25)));
                    assert_eq!(before[1].1, None);
                    assert!(view.edgeless_align_selection(AlignOp::AutoResize, cx));
                    let resized = values(view);
                    assert_eq!(resized[0].0[2..], [592.59, 200.0]);
                    assert_eq!(resized[1].0[2..], [186.67, 200.0]);
                    assert_eq!(resized[0].1, before[0].1);
                    assert_eq!(resized[1].1, None);
                    assert_eq!(resized[2], before[2]);
                    (before, resized)
                })
            })
            .unwrap();

        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                for id in [BOOKMARK, LINKED] {
                    let painted = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == id)
                        .unwrap();
                    assert!((painted.rect.h - 200.0).abs() < 0.01, "{id}");
                }

                view.edgeless_set_selection([BOOKMARK.to_owned()], cx);
                view.apply_edgeless_element_action(EdgelessElementAction::MediaSetScale(2.0), cx);
                let scaled = values(view);
                assert_eq!(scaled[0].0[2..], [1504.0, 232.0]);
                assert_eq!(scaled[0].1, before[0].1);
                assert_eq!(scaled[1..], resized[1..]);

                view.history(false, window, cx).unwrap();
                assert_eq!(values(view), resized);
                view.history(false, window, cx).unwrap();
                assert_eq!(values(view), before);
            })
        })
        .unwrap();
    }

    #[test]
    fn auto_resize_scales_selection_and_undo_restores_the_original_geometry() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        const NOTE: &str = "note-main";
        const TEXT: &str = "resize-text";
        const SYNCED: &str = "resize-synced";
        const SHAPE: &str = "shape-a";
        let ids = [NOTE, TEXT, SYNCED, SHAPE];
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(100, |page| {
                        page.set_note_edgeless_prop(
                            NOTE,
                            &["scale"],
                            SessionValue::Any(Any::from(0.8)),
                            100,
                        )?;
                        page.add_block(
                            TEXT,
                            BlockSpec::EdgelessText {
                                xywh: Some("[80,420,240,120]".into()),
                            },
                            Some("surf"),
                            None,
                            100,
                        )?;
                        page.add_block(
                            SYNCED,
                            BlockSpec::EmbedSyncedDoc {
                                page_id: "linked".into(),
                                caption: String::new(),
                            },
                            Some("surf"),
                            None,
                            100,
                        )?;
                        page.set_block_xywh(SYNCED, [420.0, 435.0, 160.0, 80.0], 100)?;
                        for (id, scale) in [(TEXT, 1.2), (SYNCED, 1.5)] {
                            page.set_block_prop(
                                id,
                                "prop:scale",
                                SessionValue::Any(Any::from(scale)),
                                100,
                            )?;
                        }
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
                view.edgeless_set_selection(ids.map(str::to_owned), cx);
            })
        })
        .unwrap();
        hw.request_frame();

        let values = |snap: &PageSnapshot| {
            let bounds = ids.map(|id| {
                if id == SHAPE {
                    let SurfaceElementKind::Shape(shape) =
                        &find_surface_element(snap, id).unwrap().1.kind
                    else {
                        panic!("expected a shape");
                    };
                    shape.xywh
                } else {
                    serde_json::from_str(
                        snap.block(id).unwrap().props["prop:xywh"].as_str().unwrap(),
                    )
                    .unwrap()
                }
            });
            let scales = [
                snap.block(NOTE).unwrap().props["prop:edgeless"]["scale"]
                    .as_f64()
                    .unwrap(),
                snap.block(TEXT).unwrap().props["prop:scale"]
                    .as_f64()
                    .unwrap(),
                snap.block(SYNCED).unwrap().props["prop:scale"]
                    .as_f64()
                    .unwrap(),
            ];
            (bounds, scales)
        };
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let before = values(view.page_snapshot().unwrap());
                let painted_rects = |view: &crate::PlaygroundView| {
                    ids.map(|id| {
                        view.edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .find(|item| item.id == id)
                            .unwrap()
                            .rect
                    })
                };
                let old_rects = painted_rects(view);
                let commits = view.local_commits();
                view.set_edgeless_readonly(true, window, cx);
                assert!(!view.edgeless_align_selection(AlignOp::AutoResize, cx));
                assert_eq!(view.local_commits(), commits);
                assert_eq!(values(view.page_snapshot().unwrap()), before);

                view.set_edgeless_readonly(false, window, cx);
                view.edgeless_set_selection(ids.map(str::to_owned), cx);
                assert!(view.edgeless_align_selection(AlignOp::AutoResize, cx));
                assert_eq!(view.local_commits(), commits + 1);
                let (bounds, scales) = values(view.page_snapshot().unwrap());
                let rects = painted_rects(view);
                for (index, [x, y, width, height]) in bounds.into_iter().enumerate() {
                    let old = before.0[index];
                    let ratio = 200.0 / f64::from(old_rects[index].h);
                    // The wire format rounds coordinates to hundredths of a pixel.
                    assert!((height - old[3] * ratio).abs() < 0.0051, "{}", ids[index]);
                    assert!((width - old[2] * ratio).abs() < 0.0051, "{}", ids[index]);
                    assert!((y - bounds[0][1]).abs() < 0.001);
                    assert!((f64::from(rects[index].x) - x).abs() < 0.0051);
                    assert!((rects[index].h - 200.0).abs() < 0.001);
                }
                let mut packed = rects;
                packed.sort_by(|a, b| a.x.total_cmp(&b.x));
                for next in packed.windows(2) {
                    assert!((next[1].x - next[0].right() - 20.0).abs() < 0.001);
                }
                for (index, scale) in scales.into_iter().enumerate() {
                    let expected = before.1[index] * 200.0 / f64::from(old_rects[index].h);
                    assert!((scale - expected).abs() < 0.001, "{}", ids[index]);
                }
                view.history(false, window, cx).unwrap();
                assert_eq!(values(view.page_snapshot().unwrap()), before);
            })
        })
        .unwrap();
    }

    #[test]
    fn drag_resize_scales_thick_brush_and_highlighter_with_line_width_inset_and_single_undo() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(100, |page| {
                        // Thick Brush (`lineWidth = 12`, `half = 6`, 3D pressure points).
                        page.add_surface_element(
                            "surf",
                            "drag-brush",
                            "b6",
                            SurfaceElementSpec::Brush {
                                seed: 11,
                                points: vec![
                                    vec![6.0, 6.0, 0.25],
                                    vec![21.0, 36.0, 0.55],
                                    vec![36.0, 66.0, 0.85],
                                ],
                                xywh: "[160,300,42,72]".into(),
                            },
                            100,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "drag-brush",
                            "lineWidth",
                            SessionValue::Any(Any::from(12.0)),
                            100,
                        )?;
                        // Thick Highlighter (`lineWidth = 30`, `half = 15`, 2D simulated-pressure points).
                        page.add_surface_element(
                            "surf",
                            "drag-highlighter",
                            "b7",
                            SurfaceElementSpec::Highlighter {
                                seed: 12,
                                points: vec![vec![15.0, 15.0], vec![55.0, 75.0]],
                                xywh: "[320,300,70,90]".into(),
                            },
                            100,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "drag-highlighter",
                            "lineWidth",
                            SessionValue::Any(Any::from(30.0)),
                            100,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
            })
        })
        .unwrap();
        hw.request_frame();

        let stroke_of = |view: &crate::PlaygroundView, id: &str| {
            let snap = view.page_snapshot().unwrap();
            match &find_surface_element(snap, id).unwrap().1.kind {
                SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => s.clone(),
                other => panic!("expected stroke for {id}, got {other:?}"),
            }
        };

        for (id, dx, dy) in [
            ("drag-brush", 60.0_f32, 90.0_f32),
            ("drag-highlighter", 80.0, 60.0),
        ] {
            let before = app
                .update(|cx| {
                    win.update(cx, |view, window, cx| {
                        let before = stroke_of(view, id);
                        view.edgeless_set_selection([id.to_owned()], cx);
                        let initial = view.collect_drag_initials();
                        let ibox = view.edgeless.authoring.selection_world_box().unwrap();
                        view.edgeless.authoring.gesture = Some(
                            blocksuite_editor::edgeless::EdgelessGesture::ResizeSelection {
                                handle: blocksuite_editor::edgeless::HandleKind::SE,
                                start_world: (ibox.right(), ibox.bottom()),
                                current_world: (ibox.right() + dx, ibox.bottom() + dy),
                                initial_box: ibox,
                                initial,
                                shift: false,
                                rotate_deg: 0.0,
                            },
                        );
                        let up = ui::MouseUpEvent {
                            button: ui::MouseButton::Left,
                            position: point(px(0.0), px(0.0)),
                            modifiers: Modifiers::default(),
                            click_count: 1,
                        };
                        view.on_edgeless_left_up(&up, window, cx);
                        before
                    })
                })
                .unwrap();
            hw.request_frame();

            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let after = stroke_of(view, id);
                    assert_eq!(after.simulated_pressure, before.simulated_pressure, "{id}");
                    let half = before.line_width * 0.5;
                    let old_inner_w = (before.xywh[2] - before.line_width).max(1.0);
                    let old_inner_h = (before.xywh[3] - before.line_width).max(1.0);
                    let new_inner_w = (after.xywh[2] - before.line_width).max(1.0);
                    let new_inner_h = (after.xywh[3] - before.line_width).max(1.0);
                    for (old_pt, new_pt) in before.points.iter().zip(&after.points) {
                        let expected_x = new_inner_w * ((old_pt[0] - half) / old_inner_w) + half;
                        let expected_y = new_inner_h * ((old_pt[1] - half) / old_inner_h) + half;
                        assert!(
                            (new_pt[0] - expected_x).abs() < 0.0051,
                            "{id} x: got {}, expected {expected_x}",
                            new_pt[0]
                        );
                        assert!(
                            (new_pt[1] - expected_y).abs() < 0.0051,
                            "{id} y: got {}, expected {expected_y}",
                            new_pt[1]
                        );
                        assert_eq!(new_pt[2], old_pt[2], "{id} pressure preserved");
                    }
                    let first = after.points.first().unwrap();
                    let last = after.points.last().unwrap();
                    assert!((first[0] - half).abs() < 0.0051, "{id} min x inset");
                    assert!((first[1] - half).abs() < 0.0051, "{id} min y inset");
                    assert!(
                        (last[0] - (after.xywh[2] - half)).abs() < 0.0051,
                        "{id} max x inset"
                    );
                    assert!(
                        (last[1] - (after.xywh[3] - half)).abs() < 0.0051,
                        "{id} max y inset"
                    );

                    let painted = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == id)
                        .unwrap();
                    assert_eq!(painted.polyline.len(), after.points.len());
                    for (&(px_w, py_w), pt) in painted.polyline.iter().zip(&after.points) {
                        assert!(
                            (f64::from(px_w) - (after.xywh[0] + pt[0])).abs() < 0.02,
                            "{id} rendered polyline x"
                        );
                        assert!(
                            (f64::from(py_w) - (after.xywh[1] + pt[1])).abs() < 0.02,
                            "{id} rendered polyline y"
                        );
                    }

                    // 1-step Undo restores exact original geometry & points.
                    view.history(false, window, cx).unwrap();
                    assert_eq!(stroke_of(view, id), before, "{id} undo");
                })
            })
            .unwrap();
            hw.request_frame();
        }
    }

    #[test]
    fn auto_resize_rotated_stroke_matches_crdt_points_and_immediate_rotated_polyline() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        let ids = ["shape-a", "rot-brush", "rot-highlighter"];
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(100, |page| {
                        page.add_surface_element(
                            "surf",
                            "rot-brush",
                            "b8",
                            SurfaceElementSpec::Brush {
                                seed: 13,
                                points: vec![
                                    vec![8.0, 8.0, 0.25],
                                    vec![23.0, 38.0, 0.5],
                                    vec![38.0, 68.0, 0.75],
                                ],
                                xywh: "[180,320,46,76]".into(),
                            },
                            100,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "rot-brush",
                            "lineWidth",
                            SessionValue::Any(Any::from(16.0)),
                            100,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "rot-brush",
                            "rotate",
                            SessionValue::Any(Any::from(35.0)),
                            100,
                        )?;
                        page.add_surface_element(
                            "surf",
                            "rot-highlighter",
                            "b9",
                            SurfaceElementSpec::Highlighter {
                                seed: 14,
                                points: vec![vec![12.0, 12.0, 0.3], vec![42.0, 72.0, 0.8]],
                                xywh: "[360,320,54,84]".into(),
                            },
                            100,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "rot-highlighter",
                            "lineWidth",
                            SessionValue::Any(Any::from(24.0)),
                            100,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "rot-highlighter",
                            "rotate",
                            SessionValue::Any(Any::from(-25.0)),
                            100,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
                view.edgeless_set_selection(ids.map(str::to_owned), cx);
            })
        })
        .unwrap();
        hw.request_frame();

        let snapshot_strokes = |view: &crate::PlaygroundView| {
            let snap = view.page_snapshot().unwrap();
            ["rot-brush", "rot-highlighter"].map(|id| {
                let (_, el) = find_surface_element(snap, id).unwrap();
                let stroke = match &el.kind {
                    SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => s.clone(),
                    other => panic!("expected stroke for {id}, got {other:?}"),
                };
                (id, el.rotate, stroke)
            })
        };

        let (before, immediate_polylines) = app
            .update(|cx| {
                win.update(cx, |view, _, cx| {
                    let before = snapshot_strokes(view);
                    assert!(view.edgeless_align_selection(AlignOp::AutoResize, cx));
                    let after = snapshot_strokes(view);
                    let mut polylines = Vec::new();
                    for ((id, old_rot, old), (_, new_rot, new)) in before.iter().zip(&after) {
                        assert!((new_rot - old_rot).abs() < 1e-6, "{id} rotate unchanged");
                        let half = old.line_width * 0.5;
                        let old_w = (old.xywh[2] - old.line_width).max(1.0);
                        let old_h = (old.xywh[3] - old.line_width).max(1.0);
                        let new_w = (new.xywh[2] - old.line_width).max(1.0);
                        let new_h = (new.xywh[3] - old.line_width).max(1.0);
                        for (old_pt, new_pt) in old.points.iter().zip(&new.points) {
                            let expected_x = new_w * ((old_pt[0] - half) / old_w) + half;
                            let expected_y = new_h * ((old_pt[1] - half) / old_h) + half;
                            assert!(
                                (new_pt[0] - expected_x).abs() < 0.0051,
                                "{id} CRDT x: got {}, expected {expected_x}",
                                new_pt[0]
                            );
                            assert!(
                                (new_pt[1] - expected_y).abs() < 0.0051,
                                "{id} CRDT y: got {}, expected {expected_y}",
                                new_pt[1]
                            );
                            assert_eq!(new_pt[2], old_pt[2], "{id} pressure");
                        }
                        // Verify immediate `next_painted.polyline` matches rotated CRDT points.
                        let painted = view
                            .edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .find(|item| item.id == *id)
                            .unwrap();
                        let [x, y, w, h] = new.xywh;
                        let cx_w = x + w * 0.5;
                        let cy_w = y + h * 0.5;
                        let (sin, cos) = new_rot.to_radians().sin_cos();
                        assert_eq!(
                            painted.polyline.len(),
                            new.points.len(),
                            "{id} polyline len"
                        );
                        for (&(px_w, py_w), pt) in painted.polyline.iter().zip(&new.points) {
                            let dx = (x + pt[0]) - cx_w;
                            let dy = (y + pt[1]) - cy_w;
                            let exp_x = cx_w + dx * cos - dy * sin;
                            let exp_y = cy_w + dx * sin + dy * cos;
                            assert!(
                                (f64::from(px_w) - exp_x).abs() < 0.05,
                                "{id} immediate rotated polyline x: got {px_w}, expected {exp_x}"
                            );
                            assert!(
                                (f64::from(py_w) - exp_y).abs() < 0.05,
                                "{id} immediate rotated polyline y: got {py_w}, expected {exp_y}"
                            );
                        }
                        polylines.push((*id, painted.polyline.clone()));
                    }
                    (before, polylines)
                })
            })
            .unwrap();

        // Next painted frame agrees with immediate `next_painted.polyline`, and 1-step Undo reverts.
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                for (id, immediate) in &immediate_polylines {
                    let repainted = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == *id)
                        .unwrap();
                    assert_eq!(repainted.polyline.len(), immediate.len());
                    for (&(ix, iy), &(rx, ry)) in immediate.iter().zip(&repainted.polyline) {
                        assert!((ix - rx).abs() < 0.05, "{id} repainted polyline x");
                        assert!((iy - ry).abs() < 0.05, "{id} repainted polyline y");
                    }
                }
                view.history(false, window, cx).unwrap();
                assert_eq!(snapshot_strokes(view), before, "rotated auto-resize undo");
            })
        })
        .unwrap();
    }
}

#[test]
fn note_style_panel_exposes_shadows_border_radius_and_scale() {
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
        "chrome.edgeless_element_toolbar.note_style.radius.slider",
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
