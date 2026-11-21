use std::time::Duration;

use blocksuite_playground_doc::{
    DocResult,
    read::{PageSnapshot, SurfaceElementKind},
    schema::{MindmapNodeSpec, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::{EntityInputHandler, Modifiers, point, px};
use y_octo::{Any, SessionValue};

use super::{WorldRect, find_surface_element, keystroke, start_edgeless_toolbar_view};
use crate::{PlaygroundView, overlays::InlineTargetEnd};

const LINES: &str = "\nOne\nTwo\nThree\nFour\nFive\nSix";

fn shape_state(snapshot: &PageSnapshot) -> ([f64; 4], String) {
    let (_, element) = find_surface_element(snapshot, "shape-a").unwrap();
    let SurfaceElementKind::Shape(shape) = &element.kind else {
        panic!("Expected a shape");
    };
    (shape.xywh, shape.text.plain.clone())
}

#[test]
fn shape_composition_grows_only_a_preview_and_a_cancel_writes_nothing() {
    #[derive(Debug, Clone, Copy)]
    enum Cancel {
        EmptyMark,
        EmptyReplace,
        DiscardPreedit,
    }
    for cancel in [
        Cancel::EmptyMark,
        Cancel::EmptyReplace,
        Cancel::DiscardPreedit,
    ] {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let base = |view: &crate::PlaygroundView| {
                    let (xywh, text) = shape_state(view.page_snapshot().unwrap());
                    (xywh, text, view.doc_rev, view.local_commits())
                };
                assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                let before = base(view);
                for composed in ["\nOne", LINES] {
                    view.replace_and_mark_text_in_range(None, composed, None, window, cx);
                }
                let editor = view.edgeless.authoring.label_editor().unwrap();
                let shown = editor.shown_world_rect();
                assert!(f64::from(shown.h) > before.0[3], "{cancel:?}: {shown:?}");
                assert_eq!(editor.world_rect.h as f64, before.0[3], "{cancel:?}");
                let live = view.edgeless.authoring.live_overrides();
                assert_eq!(
                    live.get("shape-a").map(|ov| ov.rect),
                    Some(shown),
                    "{cancel:?}"
                );
                assert_eq!(base(view), before, "{cancel:?}: composing writes nothing");
                match cancel {
                    Cancel::EmptyMark => {
                        view.replace_and_mark_text_in_range(None, "", None, window, cx)
                    }
                    Cancel::EmptyReplace => view.replace_text_in_range(None, "", window, cx),
                    Cancel::DiscardPreedit => {
                        view.finish_inline_targets(
                            InlineTargetEnd::DiscardPreedit,
                            Some(window),
                            Some(cx),
                        );
                    }
                }
                assert_eq!(base(view), before, "{cancel:?}: a cancel writes nothing");
                assert!(
                    view.edgeless.authoring.live_overrides().is_empty(),
                    "{cancel:?}"
                );
                if let Some(editor) = view.edgeless.authoring.label_editor() {
                    assert_eq!(
                        editor.shown_world_rect().h as f64,
                        before.0[3],
                        "{cancel:?}"
                    );
                }
            })
        })
        .unwrap();
    }
}

#[test]
fn shape_composition_commit_writes_height_with_text_in_one_undo_step() {
    #[derive(Debug, Clone, Copy)]
    enum Commit {
        Unmark,
        Replace,
        Flush,
        /// A host leaves the canvas: `finish_inline_targets` commits without a window.
        ModeSwitch,
    }
    for (commit, rotate) in [
        (Commit::Unmark, 0),
        (Commit::Replace, 0),
        (Commit::Flush, 0),
        (Commit::Unmark, 45),
        (Commit::Flush, 45),
        (Commit::ModeSwitch, 0),
        (Commit::ModeSwitch, 45),
    ] {
        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        let before = app
            .update(|cx| {
                win.update(cx, |view, _, cx| {
                    if rotate != 0 {
                        let page = view.page_mut().unwrap();
                        let commit = page
                            .set_surface_element_field(
                                "surf",
                                "shape-a",
                                "rotate",
                                SessionValue::Any(Any::Integer(rotate)),
                                100,
                            )
                            .unwrap()
                            .unwrap();
                        page.stop_capturing().unwrap();
                        view.did_edgeless_doc_commit(commit, cx);
                    }
                    shape_state(view.page_snapshot().unwrap())
                })
            })
            .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                view.replace_and_mark_text_in_range(None, LINES, None, window, cx);
            })
        })
        .unwrap();
        platform.advance_clock(Duration::from_millis(600));
        let grown = app
            .update(|cx| {
                win.update(cx, |view, window, cx| {
                    match commit {
                        Commit::Unmark => view.unmark_text(window, cx),
                        Commit::Replace => view.replace_text_in_range(None, LINES, window, cx),
                        Commit::Flush => {
                            assert!(view.edgeless_flush_label_edit(Some(&*window), cx))
                        }
                        Commit::ModeSwitch => {
                            view.set_mode_immediate(crate::PlaygroundMode::Page, cx);
                            assert!(view.edgeless.authoring.label_editor().is_none());
                        }
                    }
                    shape_state(view.page_snapshot().unwrap())
                })
            })
            .unwrap();
        let tag = format!("{commit:?} rotate {rotate}");
        assert!(grown.0[3] > before.0[3], "{tag}: {before:?} {grown:?}");
        assert_eq!(grown.0[2], before.0[2], "{tag}");
        assert!(grown.1.ends_with("Six"), "{tag}: {grown:?}");
        let undone = app
            .update(|cx| {
                win.update(cx, |view, _, cx| {
                    let commit = view.page_mut().unwrap().undo().unwrap().unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                    shape_state(view.page_snapshot().unwrap())
                })
            })
            .unwrap();
        assert_eq!(undone, before, "{tag}");
    }
}

#[test]
fn frame_title_hits_only_the_shown_editor_box() {
    let (_, app, win, hw) = start_edgeless_toolbar_view();
    let long_title = "Architecture overview of the native board";
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let page = view.page_mut().unwrap();
            let commit = page
                .splice_block_title_text("frame-outer", 0, 12, long_title, 100)
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    // (zoom, pan_x, pan_y, expected_visibility):
    // frame-outer sits at x=390, y=90, so its title pill sits at y=64..86 at zoom 1.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Vis {
        Full,
        PartialTop,
        Outside,
    }
    for (zoom, pan_x, pan_y, vis) in [
        (1.0_f32, 0.0_f32, 0.0_f32, Vis::Full),
        (2.0, 0.0, 0.0, Vis::Full),
        (1.0, 0.0, 74.0, Vis::PartialTop),
        (1.0, 0.0, 100.0, Vis::Outside),
        (1.0, 900.0, 0.0, Vis::Outside),
    ] {
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_edgeless_camera(pan_x, pan_y, zoom, cx)
            })
        })
        .unwrap();
        hw.request_frame();
        let (long_layout, short_layout, short_visible, canvas_origin, canvas_size, hits) = app
            .update(|cx| {
                win.update(cx, |view, window, cx| {
                    assert!(view.edgeless_begin_inline_edit("frame-outer", window, cx));
                    let long_layout = view.edgeless_label_layout_screen_bounds(window).unwrap();
                    view.replace_and_mark_text_in_range(None, "x", None, window, cx);
                    let short_layout = view.edgeless_label_layout_screen_bounds(window).unwrap();
                    let short_visible = view.edgeless_label_screen_bounds(window);
                    let (origin, size) = view.canvas_rect(window);
                    let hit = |x: f32, y: f32| view.edgeless_point_in_label_editor(x, y, window);
                    let short_x = f32::from(short_layout.origin.x) + 6.0;
                    let tail_x = f32::from(long_layout.right()) - 6.0;
                    let top_y = f32::from(short_layout.origin.y) + 2.0;
                    let bottom_y = f32::from(short_layout.bottom()) - 2.0;
                    let hits = (
                        hit(short_x, bottom_y),
                        hit(tail_x, bottom_y),
                        hit(short_x, top_y),
                    );
                    (long_layout, short_layout, short_visible, origin, size, hits)
                })
            })
            .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.finish_inline_targets(InlineTargetEnd::DiscardPreedit, Some(window), Some(cx));
            })
        })
        .unwrap();
        let tag = format!("zoom {zoom} pan ({pan_x},{pan_y}) {vis:?}");
        assert!(
            long_layout.size.width > short_layout.size.width + px(40.0),
            "{tag}"
        );
        assert!(
            !hits.1,
            "{tag}: the hidden tail of the long title does not hit"
        );
        let canvas_top = f32::from(canvas_origin.y);
        let canvas_bottom = canvas_top + f32::from(canvas_size.height);
        match vis {
            Vis::Full => {
                let vis_b = short_visible.expect("visible inside viewport");
                assert_eq!(vis_b, short_layout, "{tag}");
                let snap_b = &snap.elements["edgeless.inline_edit"].bounds;
                assert!((snap_b.y - f32::from(vis_b.origin.y)).abs() < 0.5, "{tag}");
                assert!(
                    (snap_b.height - f32::from(vis_b.size.height)).abs() < 0.5,
                    "{tag}"
                );
                assert!(hits.0 && hits.2, "{tag}: full box hits");
            }
            Vis::PartialTop => {
                let vis_b = short_visible.expect("partially visible inside viewport");
                assert!(
                    (f32::from(vis_b.origin.y) - canvas_top).abs() < 0.5,
                    "{tag}: clipped to canvas top {vis_b:?} vs {canvas_top}"
                );
                assert!(
                    vis_b.size.height < short_layout.size.height && vis_b.size.height > px(0.0),
                    "{tag}: {vis_b:?} vs {short_layout:?}"
                );
                let snap_b = &snap.elements["edgeless.inline_edit"].bounds;
                assert!(
                    snap_b.y >= canvas_top - 0.5 && snap_b.y + snap_b.height <= canvas_bottom + 0.5,
                    "{tag}: snapshot stays inside canvas {snap_b:?}"
                );
                assert!(
                    (snap_b.height - f32::from(vis_b.size.height)).abs() < 0.5,
                    "{tag}"
                );
                assert!(hits.0, "{tag}: visible bottom half hits");
                assert!(!hits.2, "{tag}: clipped top half above canvas misses");
            }
            Vis::Outside => {
                assert!(short_visible.is_none(), "{tag}: off-screen bounds are None");
                assert!(
                    !snap.elements.contains_key("edgeless.inline_edit"),
                    "{tag}: off-screen editor is not mounted"
                );
                assert!(!hits.0 && !hits.2, "{tag}: off-screen box misses");
            }
        }
    }
}

#[test]
fn frame_title_editor_takes_the_place_of_its_title_pill_at_each_zoom() {
    let (_, app, win, hw) = start_edgeless_toolbar_view();
    hw.request_frame();
    for zoom in [1.0_f32, 0.5, 2.0] {
        let frame_tl = app
            .update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.set_edgeless_camera(0.0, 0.0, zoom, cx);
                    if view.edgeless.authoring.label_editor().is_none() {
                        assert!(view.edgeless_begin_inline_edit("frame-outer", window, cx));
                    }
                    let (origin, _) = view.canvas_rect(window);
                    let tl = view
                        .edgeless
                        .camera
                        .world_to_screen(point(px(390.0), px(90.0)), origin);
                    tl
                })
            })
            .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        let b = &snap.elements["edgeless.inline_edit"].bounds;
        let (fx, fy) = (f32::from(frame_tl.x), f32::from(frame_tl.y));
        assert!((b.x - fx).abs() < 0.5, "zoom {zoom}: {b:?} vs {fx}");
        assert!(
            (b.y - (fy - 26.0)).abs() < 0.5,
            "zoom {zoom}: {b:?} vs {fy}"
        );
        assert!((b.height - 22.0).abs() < 0.5, "zoom {zoom}: {b:?}");
        assert!(b.width >= 28.0, "zoom {zoom}: {b:?}");
    }
    let colors = app
        .update(|cx| {
            win.update(cx, |view, _, _| {
                view.edgeless
                    .authoring
                    .label_editor()
                    .unwrap()
                    .frame_title_colors
            })
        })
        .unwrap();
    let (pill_bg, _) = colors.expect("the canvas paint gives the pill colors");
    assert_ne!(
        pill_bg,
        ui::Hsla::white(),
        "a filled frame keeps its fill behind the title"
    );
}

fn rect(xywh: [f64; 4]) -> WorldRect {
    WorldRect::new(
        xywh[0] as f32,
        xywh[1] as f32,
        xywh[2] as f32,
        xywh[3] as f32,
    )
}

/// The stored box and text of `shape-a`, the open editor box, and the local commit count.
fn undo_state(view: &PlaygroundView) -> ([f64; 4], String, WorldRect, u64) {
    let (xywh, text) = shape_state(view.page_snapshot().unwrap());
    let editor = view.edgeless.authoring.label_editor().unwrap();
    (xywh, text, editor.world_rect, view.local_commits())
}

#[test]
fn shape_label_undo_redo_keys_keep_redo_and_sync_editor_box_without_extra_writes() {
    let cmd = |shift| Modifiers {
        platform: true,
        control: true,
        shift,
        ..Default::default()
    };
    // (rotation, Redo key, Redo with Shift)
    for (rotate, redo_key, redo_shift) in [
        (0, "z", true),
        (0, "y", false),
        (45, "z", true),
        (45, "y", false),
    ] {
        let tag = format!("rotate {rotate} redo {redo_key} shift {redo_shift}");
        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                if rotate != 0 {
                    let page = view.page_mut().unwrap();
                    let commit = page
                        .set_surface_element_field(
                            "surf",
                            "shape-a",
                            "rotate",
                            SessionValue::Any(Any::Integer(rotate)),
                            100,
                        )
                        .unwrap()
                        .unwrap();
                    page.stop_capturing().unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                }
            })
        })
        .unwrap();
        hw.request_frame();
        let before = app
            .update(|cx| {
                win.update(cx, |view, window, cx| {
                    assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                    let before = undo_state(view);
                    view.replace_text_in_range(None, LINES, window, cx);
                    before
                })
            })
            .unwrap();
        platform.advance_clock(Duration::from_millis(600));
        let state = || {
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let editor = view.edgeless.authoring.label_editor().unwrap();
                    assert_eq!(editor.rotate_deg, rotate as f32, "{tag}");
                    assert!(editor.preview_rect.is_none(), "{tag}");
                    (undo_state(view), view.page().unwrap().can_redo())
                })
            })
            .unwrap()
        };
        let (grown, _) = state();
        assert!(grown.0[3] > before.0[3], "{tag}: {before:?} {grown:?}");
        assert!(grown.1.ends_with("Six"), "{tag}: {grown:?}");

        // Each key writes its own Undo or Redo step and nothing more.
        for (step, key, shift, want, can_redo) in [
            (1, "z", false, &before, true),
            (2, redo_key, redo_shift, &grown, false),
            (3, "z", false, &before, true),
        ] {
            keystroke(&app, win, &hw, &platform, key, cmd(shift));
            let (got, redo) = state();
            assert_eq!(got.0, want.0, "{tag} step {step}: stored box");
            assert_eq!(got.1, want.1, "{tag} step {step}: text");
            assert_eq!(got.2, rect(want.0), "{tag} step {step}: editor box");
            assert_eq!(got.3, grown.3 + step, "{tag} step {step}: commits");
            assert_eq!(redo, can_redo, "{tag} step {step}: can redo");
        }
    }
}

/// Applies one peer transaction to the open view and refreshes the view as a room update does.
fn apply_peer_edit(
    view: &mut PlaygroundView,
    client: u64,
    edit: impl FnOnce(&mut PageDocSession) -> DocResult + Clone,
) {
    let mut peer = PageDocSession::new("peer", client).unwrap();
    peer.apply_remote_update_v1(&view.page().unwrap().encode_update_v1().unwrap())
        .unwrap();
    let commit = peer.structural_edit(200, edit).unwrap().unwrap();
    view.page_mut()
        .unwrap()
        .apply_remote_update_v1(&commit.update)
        .unwrap();
    view.refresh_document();
}

fn set_field(page: &mut PageDocSession, id: &str, field: &str, value: Any) -> DocResult {
    page.set_surface_element_field("surf", id, field, SessionValue::Any(value), 200)
        .map(drop)
}

fn xywh_value(xywh: [f64; 4]) -> Any {
    Any::String(PageDocSession::format_xywh(xywh))
}

/// The stored box, rotation, and text of a Shape.
fn stored_shape(view: &PlaygroundView, id: &str) -> ([f64; 4], f64, String) {
    let (_, element) = find_surface_element(view.page_snapshot().unwrap(), id).unwrap();
    let SurfaceElementKind::Shape(shape) = &element.kind else {
        panic!("Expected a shape");
    };
    (shape.xywh, element.rotate, shape.text.plain.clone())
}

#[test]
fn remote_box_and_rotation_reach_open_shape_and_surface_text_label_editors() {
    const MOVED: [f64; 4] = [300.0, 260.0, 210.0, 130.0];
    for id in ["shape-a", "st-1"] {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .add_surface_element(
                        "surf",
                        "st-1",
                        "b2",
                        SurfaceElementSpec::Text {
                            seed: 33,
                            text: "Heading".into(),
                            xywh: "[740,380,80,24]".into(),
                        },
                        50,
                    )
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit(id, window, cx));
                let editor = view.edgeless.authoring.label_editor().unwrap();
                let text = editor.input.text.clone();
                apply_peer_edit(view, 311, move |page| {
                    set_field(page, id, "xywh", xywh_value(MOVED))?;
                    set_field(page, id, "rotate", Any::Integer(30))
                });
                let editor = view.edgeless.authoring.label_editor().unwrap();
                assert_eq!(editor.world_rect, rect(MOVED), "{id}");
                assert_eq!(editor.rotate_deg, 30.0, "{id}");
                assert_eq!(editor.effective_rotate_deg(), 30.0, "{id}");
                assert_eq!(editor.input.text, text, "{id}");
            })
        })
        .unwrap();
    }
}

#[test]
fn peer_geometry_during_shape_composition_drops_only_a_stale_preview() {
    const MOVED: [f64; 4] = [300.0, 260.0, 210.0, 130.0];
    #[derive(Debug, Clone, Copy)]
    enum Peer {
        MoveAndResize,
        Turn,
        /// The peer moves the shape by the least step that a stored `xywh` keeps.
        TinyShift,
        /// The peer moves another shape, so the preview of `shape-a` stays.
        OtherShape,
    }
    const TINY: [f64; 4] = [420.0, 160.01, 150.0, 84.0];
    for peer in [
        Peer::MoveAndResize,
        Peer::Turn,
        Peer::TinyShift,
        Peer::OtherShape,
    ] {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                let before = stored_shape(view, "shape-a");
                view.replace_and_mark_text_in_range(None, LINES, None, window, cx);
                let preview = view
                    .edgeless
                    .authoring
                    .label_editor()
                    .unwrap()
                    .preview_rect
                    .expect("the composition grows a preview");
                let commits = view.local_commits();
                apply_peer_edit(view, 312, move |page| match peer {
                    Peer::MoveAndResize => set_field(page, "shape-a", "xywh", xywh_value(MOVED)),
                    Peer::Turn => set_field(page, "shape-a", "rotate", Any::Integer(30)),
                    Peer::TinyShift => set_field(page, "shape-a", "xywh", xywh_value(TINY)),
                    Peer::OtherShape => set_field(
                        page,
                        "shape-b",
                        "xywh",
                        xywh_value([600.0, 500.0, 150.0, 84.0]),
                    ),
                });
                assert_eq!(
                    view.local_commits(),
                    commits,
                    "{peer:?}: a refresh writes nothing"
                );
                let peer_box = match peer {
                    Peer::MoveAndResize => (MOVED, 0.0),
                    Peer::Turn => (before.0, 30.0),
                    Peer::TinyShift => (TINY, 0.0),
                    Peer::OtherShape => (before.0, 0.0),
                };
                let editor = view.edgeless.authoring.label_editor().unwrap();
                assert!(editor.composing(), "{peer:?}");
                assert_eq!(editor.world_rect, rect(peer_box.0), "{peer:?}");
                assert_eq!(editor.rotate_deg, peer_box.1 as f32, "{peer:?}");
                let live = view
                    .edgeless
                    .authoring
                    .live_overrides()
                    .get("shape-a")
                    .map(|ov| ov.rect);
                match peer {
                    Peer::OtherShape => {
                        assert_eq!(editor.preview_rect, Some(preview), "{peer:?}");
                        assert_eq!(editor.shown_world_rect(), preview, "{peer:?}");
                        assert_eq!(live, Some(preview), "{peer:?}");
                    }
                    Peer::MoveAndResize | Peer::Turn | Peer::TinyShift => {
                        assert_eq!(editor.preview_rect, None, "{peer:?}");
                        assert_eq!(editor.shown_world_rect(), rect(peer_box.0), "{peer:?}");
                        assert_eq!(live, None, "{peer:?}: the canvas paints the peer box");
                    }
                }
                view.set_mode_immediate(crate::PlaygroundMode::Page, cx);
                assert!(view.edgeless.authoring.label_editor().is_none(), "{peer:?}");
                let (xywh, rotate, text) = stored_shape(view, "shape-a");
                assert!(text.ends_with("Six"), "{peer:?}: {text:?}");
                assert_eq!(rotate, peer_box.1, "{peer:?}");
                match peer {
                    Peer::OtherShape => {
                        assert_eq!(xywh[3], f64::from(preview.h), "{peer:?}: the fit height");
                    }
                    Peer::MoveAndResize | Peer::Turn | Peer::TinyShift => {
                        assert_eq!(xywh, peer_box.0, "{peer:?}: the peer box stays");
                    }
                }
            })
        })
        .unwrap();
    }
}

#[test]
fn peer_resize_sets_the_least_height_of_a_shape_label_edit() {
    // (peer height, least stored height, greatest stored height) after one typed character
    for (peer_h, least, greatest) in [(200.0, 200.0, 200.0), (40.0, 40.0, 83.0)] {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                let (xywh, ..) = stored_shape(view, "shape-a");
                apply_peer_edit(view, 313, move |page| {
                    set_field(
                        page,
                        "shape-a",
                        "xywh",
                        xywh_value([xywh[0], xywh[1], xywh[2], peer_h]),
                    )
                });
                let editor = view.edgeless.authoring.label_editor().unwrap();
                assert_eq!(editor.min_world_height, peer_h as f32, "peer {peer_h}");
                view.replace_text_in_range(None, "x", window, cx);
                let (xywh, _, text) = stored_shape(view, "shape-a");
                assert!(text.ends_with('x'), "peer {peer_h}: {text:?}");
                assert!(
                    (least..=greatest).contains(&xywh[3]),
                    "peer {peer_h}: {xywh:?}"
                );
            })
        })
        .unwrap();
    }
}

#[test]
fn peer_hide_or_mindmap_fold_closes_the_label_editor_without_writes() {
    #[derive(Debug, Clone, Copy)]
    enum Peer {
        Hide,
        FoldBranch,
        /// The mind map nodes share one origin, so the surface layout places them.
        HideUnplacedNode,
    }
    for (id, peer) in [
        ("shape-a", Peer::Hide),
        ("mm-c1", Peer::FoldBranch),
        ("um-c1", Peer::HideUnplacedNode),
    ] {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(50, |page| {
                        let mut children = Vec::new();
                        for (node, index, parent) in [
                            ("um-root", "c1", None),
                            ("um-c1", "c2", Some("um-root")),
                            ("um-c2", "c3", Some("um-root")),
                        ] {
                            page.add_surface_element(
                                "surf",
                                node,
                                index,
                                SurfaceElementSpec::Shape {
                                    shape_type: "rect".into(),
                                    xywh: "[0,0,120,40]".into(),
                                    seed: 41,
                                    filled: true,
                                    text: Some(node.into()),
                                },
                                50,
                            )?;
                            children.push((
                                node.to_string(),
                                MindmapNodeSpec {
                                    index: index.into(),
                                    parent: parent.map(Into::into),
                                    collapsed: false,
                                },
                            ));
                        }
                        page.add_surface_element(
                            "surf",
                            "um-1",
                            "c4",
                            SurfaceElementSpec::Mindmap {
                                seed: 44,
                                style: 1,
                                layout_type: 0,
                                children,
                            },
                            50,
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
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit(id, window, cx), "{peer:?}");
                let (_, _, text) = stored_shape(view, id);
                view.replace_and_mark_text_in_range(None, LINES, None, window, cx);
                let commits = view.local_commits();
                apply_peer_edit(view, 314, move |page| match peer {
                    Peer::Hide | Peer::HideUnplacedNode => set_field(page, id, "hidden", Any::True),
                    Peer::FoldBranch => {
                        let root = MindmapNodeSpec {
                            index: "a0".into(),
                            parent: None,
                            collapsed: true,
                        };
                        page.apply_mindmap_children_delta(
                            "surf",
                            "mm-1",
                            &[("mm-root".into(), root)],
                            &[],
                        )
                    }
                });
                assert!(view.edgeless.authoring.label_editor().is_none(), "{peer:?}");
                assert!(
                    view.edgeless.authoring.live_overrides().is_empty(),
                    "{peer:?}"
                );
                assert_eq!(view.local_commits(), commits, "{peer:?}");
                assert_eq!(stored_shape(view, id).2, text, "{peer:?}");
            })
        })
        .unwrap();
    }
}
