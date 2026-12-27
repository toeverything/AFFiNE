use blocksuite_playground_doc::{
    schema::{BlockSpec, MindmapNodeSpec, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::EntityInputHandler;
use y_octo::{Any, SessionValue};

use super::*;

fn contains_point(vp: [f64; 4], x: f64, y: f64) -> bool {
    x >= vp[0] && x <= vp[0] + vp[2] && y >= vp[1] && y <= vp[1] + vp[3]
}

fn switch_to_edgeless(ui: &Ui) -> EditorHandle {
    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(crate::split_view::DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    ui.handle().expect("edgeless handle")
}

#[test]
fn edgeless_select_and_focus_selects_fits_exits_inline_edit_and_guards_lifecycle() {
    let ui = Ui::new();
    let page_handle = ui.handle().expect("page handle");

    // Page mode returns `Ok(false)` with no side effects.
    assert!(
        !ui.app(|cx| page_handle.edgeless_select_and_focus(&["any-id".into()], cx))
            .unwrap()
    );

    let handle = switch_to_edgeless(&ui);
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let surface_id = page.ensure_surface_block(1)?;
            page.add_surface_element(
                &surface_id,
                "focus-shape",
                "z0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([3200.0, 2400.0, 220.0, 120.0]),
                    seed: 11,
                    filled: true,
                    text: Some("Far Shape".into()),
                },
                2,
            )?;
            page.add_surface_element(
                &surface_id,
                "focus-mm-root",
                "z1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([-2800.0, -1800.0, 180.0, 64.0]),
                    seed: 12,
                    filled: true,
                    text: Some("Root".into()),
                },
                3,
            )?;
            page.add_surface_element(
                &surface_id,
                "focus-mm-child",
                "z2",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([-2520.0, -1800.0, 160.0, 56.0]),
                    seed: 13,
                    filled: true,
                    text: Some("Branch".into()),
                },
                4,
            )?;
            page.add_surface_element(
                &surface_id,
                "focus-mindmap",
                "z3",
                SurfaceElementSpec::Mindmap {
                    seed: 14,
                    style: 1,
                    layout_type: 0,
                    children: vec![
                        (
                            "focus-mm-root".into(),
                            MindmapNodeSpec {
                                index: "a0".into(),
                                parent: None,
                                collapsed: false,
                            },
                        ),
                        (
                            "focus-mm-child".into(),
                            MindmapNodeSpec {
                                index: "a1".into(),
                                parent: Some("focus-mm-root".into()),
                                collapsed: false,
                            },
                        ),
                    ],
                },
                5,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();

    for (case, input, expected_ok, expected_sel, expected_point) in [
        ("empty input", vec![], false, vec![], None),
        (
            "unknown ids",
            vec!["no-such-1".into(), "no-such-2".into()],
            false,
            vec![],
            None,
        ),
        (
            "shape with unknown filtered out",
            vec!["focus-shape".into(), "missing".into()],
            true,
            vec!["focus-shape".to_string()],
            Some((3310.0, 2460.0)),
        ),
        (
            "mindmap container",
            vec!["focus-mindmap".into()],
            true,
            vec!["focus-mindmap".to_string()],
            Some((-2580.0, -1768.0)),
        ),
    ] {
        let ok = ui
            .app(|cx| handle.edgeless_select_and_focus(&input, cx))
            .unwrap();
        assert_eq!(ok, expected_ok, "{case}");
        if expected_ok {
            ui.frame();
            let sel = ui.app(|cx| handle.selection_snapshot(cx)).unwrap();
            assert_eq!(sel.edgeless_selection, expected_sel, "{case}");
            let vp = ui
                .app(|cx| handle.edgeless_viewport_bounds(cx))
                .expect("edgeless viewport");
            if let Some((px, py)) = expected_point {
                assert!(
                    contains_point(vp, px, py),
                    "{case}: viewport {vp:?} must contain ({px}, {py})"
                );
            }
        }
    }

    // Active inline edit exits when `edgeless_select_and_focus` runs.
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["focus-shape".into()], cx))
            .unwrap()
    );
    ui.frame();
    ui.view(|view, window, cx| assert!(view.edgeless_begin_inline_edit("focus-shape", window, cx)));
    ui.frame();
    assert!(ui.has("edgeless.inline_edit"));
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["focus-shape".into()], cx))
            .unwrap()
    );
    ui.frame();
    assert!(!ui.has("edgeless.inline_edit"));

    // Read-only (locked pane) still allows viewing/focusing without error.
    let (pane, tab) = ui.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        let ids = (pane.id, pane.active_tab().id);
        assert!(shell.toggle_pane_lock(ids.0, ids.1, DOC));
        cx.notify();
        ids
    });
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["focus-shape".into()], cx))
            .unwrap()
    );
    ui.shell(|shell, _, cx| {
        assert!(!shell.toggle_pane_lock(pane, tab, DOC));
        cx.notify();
    });

    // During shell render, returns `Err(EditorError::Stale)`.
    ui.shell(|shell, _, cx| {
        let _rendering = shell.rendering_contributions();
        assert!(matches!(
            handle.edgeless_select_and_focus(&["focus-shape".into()], cx),
            Err(EditorError::Stale)
        ));
    });

    // Stale handle after navigating away returns `Err(EditorError::Stale)`.
    ui.shell(|shell, _, cx| {
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    ui.frame();
    assert!(matches!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["focus-shape".into()], cx)),
        Err(EditorError::Stale)
    ));
}

#[test]
fn edgeless_select_and_focus_refuses_active_ime_composition_without_side_effects() {
    let ui = Ui::new();
    let handle = switch_to_edgeless(&ui);
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_surface_element(
                &sid,
                "ime-target-shape",
                "z0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([4200.0, 2600.0, 200.0, 100.0]),
                    seed: 21,
                    filled: true,
                    text: Some("Target".into()),
                },
                2,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();

    // Find the showcase Note block and begin inline editing on it with active IME preedit.
    let note_id = ui
        .app(|cx| handle.read_page(cx))
        .unwrap()
        .root
        .as_ref()
        .unwrap()
        .children
        .iter()
        .find(|n| {
            matches!(
                n.content,
                blocksuite_playground_doc::read::BlockContent::Note { .. }
            )
        })
        .expect("showcase note")
        .id
        .clone();
    ui.view(|view, window, cx| assert!(view.edgeless_begin_inline_edit(&note_id, window, cx)));
    ui.frame();
    let commits_before = ui.app(|cx| handle.local_commits(cx)).unwrap();
    ui.view(|view, window, cx| {
        view.replace_and_mark_text_in_range(None, "中文", None, window, cx);
    });
    let cam_before = ui.view(|view, _, _| view.edgeless_camera());
    let sel_before = ui.app(|cx| handle.selection_snapshot(cx)).unwrap();
    assert!(sel_before.composing);

    // Calling `edgeless_select_and_focus` during IME composition returns `Err(Composing)` with
    // zero side effects on camera, selection, preedit, or document commits.
    assert!(matches!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["ime-target-shape".into()], cx)),
        Err(EditorError::Composing)
    ));
    let cam_after = ui.view(|view, _, _| view.edgeless_camera());
    assert!((cam_after.pan_x - cam_before.pan_x).abs() < 1e-4);
    assert!((cam_after.pan_y - cam_before.pan_y).abs() < 1e-4);
    assert!((cam_after.zoom - cam_before.zoom).abs() < 1e-4);
    let sel_after = ui.app(|cx| handle.selection_snapshot(cx)).unwrap();
    assert!(sel_after.composing);
    assert_eq!(sel_after.edgeless_selection, sel_before.edgeless_selection);
    assert_eq!(
        ui.app(|cx| handle.local_commits(cx)).unwrap(),
        commits_before
    );

    // Committing IME writes once, and focusing now succeeds.
    ui.view(|view, window, cx| view.unmark_text(window, cx));
    ui.frame();
    assert_eq!(
        ui.app(|cx| handle.local_commits(cx)).unwrap(),
        commits_before + 1
    );
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["ime-target-shape".into()], cx))
            .unwrap()
    );
    ui.frame();
    let vp = ui
        .app(|cx| handle.edgeless_viewport_bounds(cx))
        .expect("edgeless viewport");
    assert!(contains_point(vp, 4300.0, 2650.0));
}

#[test]
fn edgeless_select_and_focus_excludes_non_spatial_blocks_and_recomputes_after_same_turn_edits() {
    let ui = Ui::new();
    let handle = switch_to_edgeless(&ui);

    // 1. Add a DocOnly Note, an Image nested inside an existing Note, a painted Shape, and an
    //    empty EdgelessText.
    let (root_id, existing_note_id) = {
        let snap = ui.app(|cx| handle.read_page(cx)).unwrap();
        let root = snap.root.as_ref().unwrap();
        let note = root
            .children
            .iter()
            .find(|n| {
                matches!(
                    n.content,
                    blocksuite_playground_doc::read::BlockContent::Note { .. }
                )
            })
            .expect("showcase note");
        (root.id.clone(), note.id.clone())
    };
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            page.add_block(
                "doc-only-note",
                BlockSpec::Note {
                    xywh: Some(PageDocSession::format_xywh([1200.0, 1200.0, 400.0, 120.0])),
                },
                Some(&root_id),
                None,
                1,
            )?;
            page.set_block_prop(
                "doc-only-note",
                "prop:displayMode",
                SessionValue::Any(Any::String("doc".into())),
                2,
            )?;
            page.add_block(
                "nested-note-img",
                BlockSpec::Image {
                    source_id: "nested-img-src".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 80.0,
                    xywh: Some(PageDocSession::format_xywh([100.0, 100.0, 120.0, 80.0])),
                },
                Some(&existing_note_id),
                None,
                3,
            )?;
            let sid = page.ensure_surface_block(4)?;
            page.add_surface_element(
                &sid,
                "movable-shape",
                "z0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([100.0, 100.0, 180.0, 90.0]),
                    seed: 31,
                    filled: true,
                    text: Some("Move Me".into()),
                },
                5,
            )?;
            page.add_surface_element(
                &sid,
                "deletable-shape",
                "z1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([400.0, 100.0, 180.0, 90.0]),
                    seed: 32,
                    filled: true,
                    text: Some("Delete Me".into()),
                },
                6,
            )?;
            page.add_surface_element(
                &sid,
                "anchor-shape",
                "z2",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([-2000.0, -2000.0, 160.0, 80.0]),
                    seed: 33,
                    filled: true,
                    text: Some("Anchor".into()),
                },
                7,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();

    // DocOnly Note and nested Image inside Note are excluded and leave selection unchanged.
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["anchor-shape".into()], cx))
            .unwrap()
    );
    ui.frame();
    for excluded in ["doc-only-note", "nested-note-img"] {
        assert!(
            !ui.app(|cx| handle.edgeless_select_and_focus(&[excluded.into()], cx))
                .unwrap(),
            "{excluded} must not be treated as a spatial canvas item"
        );
        assert_eq!(
            ui.app(|cx| handle.selection_snapshot(cx))
                .unwrap()
                .edgeless_selection,
            vec!["anchor-shape".to_string()],
            "selection must stay unchanged after rejecting {excluded}"
        );
    }

    // 2. Painted Shape moved far away via `edit_page` -> 0-frame focus hits NEW coordinates.
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(8)?;
            page.set_surface_element_field(
                &sid,
                "movable-shape",
                "xywh",
                SessionValue::Any(Any::String(PageDocSession::format_xywh([
                    7800.0, -5400.0, 180.0, 90.0,
                ]))),
                9,
            )?;
            Ok(())
        })
    })
    .unwrap();
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["movable-shape".into()], cx))
            .unwrap()
    );
    ui.frame();
    let vp_moved = ui
        .app(|cx| handle.edgeless_viewport_bounds(cx))
        .expect("edgeless viewport");
    assert!(
        contains_point(vp_moved, 7890.0, -5355.0),
        "moved shape viewport {vp_moved:?} must contain new center (7890, -5355)"
    );
    assert!(
        !contains_point(vp_moved, 190.0, 145.0),
        "moved shape viewport {vp_moved:?} must not focus stale old center (190, 145)"
    );

    // 3. Painted Shape deleted via `edit_page` -> 0-frame focus returns `Ok(false)` without selecting.
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(10)?;
            page.remove_surface_element(&sid, "deletable-shape", 11)?;
            Ok(())
        })
    })
    .unwrap();
    assert!(
        !ui.app(|cx| handle.edgeless_select_and_focus(&["deletable-shape".into()], cx))
            .unwrap()
    );
    assert_eq!(
        ui.app(|cx| handle.selection_snapshot(cx))
            .unwrap()
            .edgeless_selection,
        vec!["movable-shape".to_string()]
    );

    // 4. Mixed IDs (existing painted + newly inserted in same turn) -> deferred fit includes both.
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(12)?;
            page.add_surface_element(
                &sid,
                "mixed-new-shape",
                "z3",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([-1600.0, -1800.0, 160.0, 80.0]),
                    seed: 34,
                    filled: true,
                    text: Some("Mixed New".into()),
                },
                13,
            )?;
            Ok(())
        })
    })
    .unwrap();
    assert!(
        ui.app(|cx| {
            handle.edgeless_select_and_focus(&["anchor-shape".into(), "mixed-new-shape".into()], cx)
        })
        .unwrap()
    );
    ui.frame();
    let vp_mixed = ui
        .app(|cx| handle.edgeless_viewport_bounds(cx))
        .expect("edgeless viewport");
    assert!(
        contains_point(vp_mixed, -1920.0, -1960.0) && contains_point(vp_mixed, -1520.0, -1760.0),
        "mixed deferred focus viewport {vp_mixed:?} must contain both anchor and newly inserted shape"
    );

    // 5. Empty EdgelessText removed on inline-edit exit -> rechecked `matched` becomes empty -> `Ok(false)`.
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(14)?;
            page.add_block(
                "empty-etext",
                BlockSpec::EdgelessText {
                    xywh: Some(PageDocSession::format_xywh([500.0, 500.0, 120.0, 32.0])),
                },
                Some(&sid),
                None,
                15,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();
    ui.view(|view, window, cx| assert!(view.edgeless_begin_inline_edit("empty-etext", window, cx)));
    ui.frame();
    assert!(
        !ui.app(|cx| handle.edgeless_select_and_focus(&["empty-etext".into()], cx))
            .unwrap()
    );
}

#[test]
fn edgeless_select_and_focus_pending_fit_cancels_on_manual_pan() {
    let ui = Ui::new();
    let handle = switch_to_edgeless(&ui);

    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_surface_element(
                &sid,
                "pan-cancel-shape",
                "z0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([-9000.0, 8000.0, 180.0, 80.0]),
                    seed: 41,
                    filled: true,
                    text: None,
                },
                2,
            )
        })
    })
    .unwrap();
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["pan-cancel-shape".into()], cx))
            .unwrap()
    );
    ui.view(|view, _, cx| view.set_edgeless_pan(123.0, -456.0, cx));
    ui.frame();
    let cam = ui.view(|view, _, _| view.edgeless_camera());
    assert!((cam.pan_x - 123.0).abs() < 1e-3 && (cam.pan_y + 456.0).abs() < 1e-3);
}

#[test]
fn edgeless_select_and_focus_excludes_hidden_and_collapsed_mindmap_descendants() {
    let ui = Ui::new();
    let handle = switch_to_edgeless(&ui);

    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_surface_element(
                &sid,
                "focus-shape",
                "z0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([3200.0, 2400.0, 220.0, 120.0]),
                    seed: 51,
                    filled: true,
                    text: Some("Visible".into()),
                },
                2,
            )?;
            page.add_surface_element(
                &sid,
                "hidden-shape",
                "z1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([9500.0, 8200.0, 200.0, 100.0]),
                    seed: 52,
                    filled: true,
                    text: Some("Hidden".into()),
                },
                3,
            )?;
            page.set_surface_element_field(
                &sid,
                "hidden-shape",
                "hidden",
                SessionValue::Any(Any::True),
                4,
            )?;
            page.add_surface_element(
                &sid,
                "focus-mm-root",
                "z2",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([-2800.0, -1800.0, 180.0, 64.0]),
                    seed: 53,
                    filled: true,
                    text: Some("Root".into()),
                },
                5,
            )?;
            page.add_surface_element(
                &sid,
                "focus-mm-child",
                "z3",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([-2520.0, -1800.0, 160.0, 56.0]),
                    seed: 54,
                    filled: true,
                    text: Some("Collapsed child".into()),
                },
                6,
            )?;
            page.add_surface_element(
                &sid,
                "focus-mindmap",
                "z4",
                SurfaceElementSpec::Mindmap {
                    seed: 55,
                    style: 1,
                    layout_type: 0,
                    children: vec![
                        (
                            "focus-mm-root".into(),
                            MindmapNodeSpec {
                                index: "a0".into(),
                                parent: None,
                                collapsed: true,
                            },
                        ),
                        (
                            "focus-mm-child".into(),
                            MindmapNodeSpec {
                                index: "a1".into(),
                                parent: Some("focus-mm-root".into()),
                                collapsed: false,
                            },
                        ),
                    ],
                },
                7,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();

    // Select `focus-shape` and enter inline edit.
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["focus-shape".into()], cx))
            .unwrap()
    );
    ui.frame();
    ui.view(|view, window, cx| assert!(view.edgeless_begin_inline_edit("focus-shape", window, cx)));
    ui.frame();
    assert!(ui.has("edgeless.inline_edit"));

    let cam_before = ui.view(|view, _, _| view.edgeless_camera());
    let sel_before = ui.app(|cx| handle.selection_snapshot(cx)).unwrap();

    // 1. Collapsed mindmap descendant and hidden shape both return Ok(false) with zero side
    // effects (same frame and next frame).
    for hidden_id in ["focus-mm-child", "hidden-shape"] {
        assert!(
            !ui.app(|cx| handle.edgeless_select_and_focus(&[hidden_id.into()], cx))
                .unwrap(),
            "{hidden_id} must be rejected"
        );
        assert!(ui.has("edgeless.inline_edit"));
        assert_eq!(
            ui.app(|cx| handle.selection_snapshot(cx))
                .unwrap()
                .edgeless_selection,
            sel_before.edgeless_selection
        );
        let cam_same = ui.view(|view, _, _| view.edgeless_camera());
        assert!((cam_same.pan_x - cam_before.pan_x).abs() < 1e-4);
        assert!((cam_same.pan_y - cam_before.pan_y).abs() < 1e-4);
        assert!((cam_same.zoom - cam_before.zoom).abs() < 1e-4);
        ui.frame();
        assert!(ui.has("edgeless.inline_edit"));
        assert_eq!(
            ui.app(|cx| handle.selection_snapshot(cx))
                .unwrap()
                .edgeless_selection,
            sel_before.edgeless_selection
        );
        let cam_next = ui.view(|view, _, _| view.edgeless_camera());
        assert!((cam_next.pan_x - cam_before.pan_x).abs() < 1e-4);
        assert!((cam_next.pan_y - cam_before.pan_y).abs() < 1e-4);
        assert!((cam_next.zoom - cam_before.zoom).abs() < 1e-4);
    }

    // 2. Mixed request on already-rendered revision selects and focuses only the visible element.
    assert!(
        ui.app(|cx| {
            handle.edgeless_select_and_focus(
                &[
                    "hidden-shape".into(),
                    "focus-mm-child".into(),
                    "focus-shape".into(),
                ],
                cx,
            )
        })
        .unwrap()
    );
    ui.frame();
    assert_eq!(
        ui.app(|cx| handle.selection_snapshot(cx))
            .unwrap()
            .edgeless_selection,
        vec!["focus-shape".to_string()]
    );
    let vp_rendered = ui
        .app(|cx| handle.edgeless_viewport_bounds(cx))
        .expect("edgeless viewport");
    assert!(contains_point(vp_rendered, 3310.0, 2460.0));
    assert!(!contains_point(vp_rendered, 9600.0, 8250.0));

    // 3. Same-turn edit (unrendered doc_rev) with mixed visible + hidden + collapsed IDs selects
    // and focuses only the newly inserted visible element.
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(8)?;
            page.add_surface_element(
                &sid,
                "same-turn-visible",
                "z5",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([-7400.0, 6200.0, 200.0, 100.0]),
                    seed: 56,
                    filled: true,
                    text: Some("Fresh".into()),
                },
                9,
            )
        })
    })
    .unwrap();
    assert!(
        ui.app(|cx| {
            handle.edgeless_select_and_focus(
                &[
                    "hidden-shape".into(),
                    "focus-mm-child".into(),
                    "same-turn-visible".into(),
                ],
                cx,
            )
        })
        .unwrap()
    );
    assert_eq!(
        ui.app(|cx| handle.selection_snapshot(cx))
            .unwrap()
            .edgeless_selection,
        vec!["same-turn-visible".to_string()]
    );
    ui.frame();
    let vp_same_turn = ui
        .app(|cx| handle.edgeless_viewport_bounds(cx))
        .expect("edgeless viewport");
    assert!(
        contains_point(vp_same_turn, -7300.0, 6250.0),
        "expected viewport {vp_same_turn:?} to contain same-turn-visible"
    );
    assert!(!contains_point(vp_same_turn, 9600.0, 8250.0));
}
