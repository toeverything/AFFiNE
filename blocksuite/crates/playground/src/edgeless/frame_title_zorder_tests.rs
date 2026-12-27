//! Regression tests for Edgeless Frame title z-order, hit-testing, nested offset,
//! parent-constrained wrap padding, zoom-out hiding, and sequential `Frame N+1` titles.

use blocksuite_editor::edgeless::{EdgelessTool, LabelTarget, SpatialItemKind, WorldRect};
use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType, SurfaceElementSpec};
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, WindowBounds, WindowOptions, point, px, size,
};
use y_octo::{Any, SessionValue};

use crate::{DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView};

use super::edgeless_toolbar_tests::maybe_save_png;

pub(super) fn empty_edgeless_doc() -> DocState {
    let mut state = DocState::new("w", 201).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Frame Z-Order Test", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Frame Z-Order Test".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
        .unwrap();
    state
}

pub(super) fn start_edgeless(
    state: DocState,
    width: u32,
    height: u32,
    pan: (f32, f32),
    zoom: f32,
) -> (
    std::rc::Rc<HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
) {
    let platform = HeadlessPlatform::new(width, height, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app
        .update(|cx| {
            let bounds = Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(width as f32), px(height as f32)),
            );
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            PlaygroundOptions {
                                mode: PlaygroundMode::Edgeless,
                                hide_chrome: true,
                                ..Default::default()
                            },
                            cx,
                        );
                        view.set_document(state, cx);
                        view.set_edgeless_camera(pan.0, pan.1, zoom, cx);
                        view
                    })
                },
            )
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();
    hw.request_frame();
    (platform, app, win, hw)
}

fn find_frame<'a>(node: &'a BlockNode, id: &str) -> Option<&'a BlockNode> {
    if node.id == id {
        return Some(node);
    }
    node.children.iter().find_map(|c| find_frame(c, id))
}

fn frame_title_of(view: &PlaygroundView, id: &str) -> Option<String> {
    let root = view.snapshot.as_ref()?.root.as_ref()?;
    match &find_frame(root, id)?.content {
        BlockContent::Frame { title, .. } => Some(title.plain.clone()),
        _ => None,
    }
}

fn click_world(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    hw: &ui::HeadlessWindow,
    wx: f32,
    wy: f32,
    click_count: usize,
) {
    let pos = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                v.edgeless
                    .camera
                    .world_to_screen(point(px(wx), px(wy)), point(px(0.0), px(0.0)))
            })
        })
        .unwrap();
    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: pos,
        click_count,
        ..Default::default()
    }));
    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: pos,
        click_count,
        ..Default::default()
    }));
    hw.request_frame();
}

#[test]
fn frame_title_paints_and_hit_tests_above_overlapping_note() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();

    // Frame painted first (`a0`) with a colored fill so its title pill stands out against a Note.
    page.add_frame_with_children(
        Some("surf"),
        "frame-1",
        "Frame 1",
        "a0",
        [100.0, 120.0, 420.0, 260.0],
        &[],
        20,
    )
    .unwrap();
    page.set_block_prop(
        "frame-1",
        "prop:background",
        SessionValue::Any(Any::String("--affine-palette-shape-blue".into())),
        21,
    )
    .unwrap();

    // Note painted AFTER the Frame (`a5`), overlapping Frame 1's title pill (`y = 94..116`).
    page.add_block(
        "note-1",
        BlockSpec::Note {
            xywh: Some("[60,40,260,140]".into()),
        },
        Some("root"),
        None,
        30,
    )
    .unwrap();
    page.set_block_prop(
        "note-1",
        "prop:index",
        SessionValue::Any(Any::String("a5".into())),
        30,
    )
    .unwrap();
    page.add_block(
        "note-1-p",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Overlapping Note".into(),
        },
        Some("note-1"),
        None,
        31,
    )
    .unwrap();

    let (_platform, app, win, hw) = start_edgeless(state, 640, 480, (0.0, 0.0), 1.0);
    maybe_save_png(&app, win, "frame-title-over-note.png");

    // 1. Pixel check: Frame title pill renders ABOVE the overlapping Note card.
    let pill = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                v.edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "frame-1")
                    .and_then(|i| i.title_pill_rect)
                    .expect("frame-1 title_pill_rect")
            })
        })
        .unwrap();
    let img = app
        .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
        .unwrap()
        .expect("render_to_image");
    let (note_px, pill_px) = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                let n = v
                    .edgeless
                    .camera
                    .world_to_screen(point(px(75.0), px(55.0)), point(px(0.0), px(0.0)));
                let p = v.edgeless.camera.world_to_screen(
                    point(px(pill.x + 2.0), px(pill.y + 3.0)),
                    point(px(0.0), px(0.0)),
                );
                (
                    (f32::from(n.x) as u32, f32::from(n.y) as u32),
                    (f32::from(p.x) as u32, f32::from(p.y) as u32),
                )
            })
        })
        .unwrap();
    let note_bg = img.get_pixel(note_px.0, note_px.1);
    let pill_sample = img.get_pixel(pill_px.0, pill_px.1);
    assert_ne!(
        pill_sample, note_bg,
        "Frame title pill must paint above the overlapping Note (got Note background pixel)"
    );

    // 2. Single-click on overlapped title pill selects Frame, not Note.
    let (px_w, py_w) = pill.center();
    click_world(&app, win, &hw, px_w, py_w, 1);
    let sel = app
        .update(|cx| win.read_with(cx, |v, _| v.edgeless_selection().clone()))
        .unwrap();
    assert!(
        sel.contains("frame-1") && !sel.contains("note-1"),
        "clicking overlapped Frame title pill must select frame-1, got {sel:?}"
    );

    // 3. Double-click on overlapped title pill opens FrameTitle inline editor.
    click_world(&app, win, &hw, px_w, py_w, 2);
    let editing_frame_title = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                matches!(
                    v.edgeless.authoring.label_editor().map(|e| &e.target),
                    Some(LabelTarget::FrameTitle { id }) if id == "frame-1"
                )
            })
        })
        .unwrap();
    assert!(
        editing_frame_title,
        "double-clicking overlapped Frame title pill must open FrameTitle editor"
    );

    // 4. Even when the overlapping Note is Active, clicking the Frame title pill yields to Frame.
    click_world(&app, win, &hw, 280.0, 70.0, 1);
    click_world(&app, win, &hw, 280.0, 70.0, 2);
    click_world(&app, win, &hw, px_w, py_w, 1);
    let sel_after_active = app
        .update(|cx| win.read_with(cx, |v, _| v.edgeless_selection().clone()))
        .unwrap();
    assert!(
        sel_after_active.contains("frame-1"),
        "clicking Frame title pill over an Active Note must select frame-1, got {sel_after_active:?}"
    );
}

#[test]
fn nested_frame_title_offset_wrap_padding_and_sequential_titles_match_js_0275() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();

    page.add_frame_with_children(
        Some("surf"),
        "outer",
        "Outer Frame",
        "a0",
        [40.0, 80.0, 500.0, 360.0],
        &["inner", "shape-in"],
        20,
    )
    .unwrap();
    page.add_frame_with_children(
        Some("surf"),
        "inner",
        "Nested Frame",
        "a1",
        [80.0, 140.0, 240.0, 160.0],
        &[],
        21,
    )
    .unwrap();
    page.add_surface_element(
        "surf",
        "shape-in",
        "a2",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[60,100,80,60]".into(),
            seed: 1,
            filled: true,
            text: None,
        },
        22,
    )
    .unwrap();
    page.add_surface_element(
        "surf",
        "shape-out",
        "a3",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[620,100,80,60]".into(),
            seed: 2,
            filled: true,
            text: None,
        },
        23,
    )
    .unwrap();

    let (_platform, app, win, hw) = start_edgeless(state, 800, 520, (0.0, 0.0), 1.0);
    maybe_save_png(&app, win, "nested-frame-offset.png");

    // 1. Nested Frame title offset is `4 / zoom` on both X and Y (`nestedFrameOffset = 4`).
    for zoom in [1.0_f32, 2.0_f32] {
        app.update(|cx| win.update(cx, |v, _, cx| v.set_edgeless_camera(0.0, 0.0, zoom, cx)))
            .unwrap();
        hw.request_frame();
        let pill = app
            .update(|cx| {
                win.read_with(cx, |v, _| {
                    v.edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "inner")
                        .and_then(|i| i.title_pill_rect)
                        .expect("inner title_pill_rect")
                })
            })
            .unwrap();
        assert!(
            (pill.x - (80.0 + 4.0 / zoom)).abs() < 0.01
                && (pill.y - (140.0 + 4.0 / zoom)).abs() < 0.01,
            "zoom={zoom}: expected nested pill at ({}, {}), got ({}, {})",
            80.0 + 4.0 / zoom,
            140.0 + 4.0 / zoom,
            pill.x,
            pill.y
        );
    }

    // 2. Wrap selected shape inside `outer`: `min(0.5 * gap, 40)` per side, title `Frame 3`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
            v.edgeless_set_selection(["shape-in".into()], cx);
            assert!(v.edgeless_wrap_selection_in_frame(cx));
        })
    })
    .unwrap();
    hw.request_frame();
    let (wrapped_in_rect, wrapped_in_title) = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                let id = v.edgeless_selection().iter().next().unwrap().clone();
                let rect = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == id)
                    .unwrap()
                    .rect;
                (rect, frame_title_of(v, &id).unwrap())
            })
        })
        .unwrap();
    // Exact BlockSuite `0.27.5` `frame-manager.ts:349-363` 4-step order:
    // `x -= min(0.5*(60-40), 40) = 50`, `y -= min(0.5*(100-80), 40) = 90`,
    // `w += min(0.5*(540-50-80), 40) = 120`, `h += min(0.5*(440-90-60), 40) = 100`.
    assert_eq!(
        wrapped_in_rect,
        WorldRect::new(50.0, 90.0, 120.0, 100.0),
        "wrapped Frame inside parent must follow BlockSuite 0.27.5 frame-manager.ts:349-363"
    );
    assert_eq!(wrapped_in_title, "Frame 3");

    // 3. Wrap selected shape outside any parent Frame: full 40px padding, title `Frame 4`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-out".into()], cx);
            assert!(v.edgeless_wrap_selection_in_frame(cx));
        })
    })
    .unwrap();
    hw.request_frame();
    let (wrapped_out_rect, wrapped_out_title) = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                let id = v.edgeless_selection().iter().next().unwrap().clone();
                let rect = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == id)
                    .unwrap()
                    .rect;
                (rect, frame_title_of(v, &id).unwrap())
            })
        })
        .unwrap();
    assert_eq!(
        wrapped_out_rect,
        WorldRect::new(580.0, 60.0, 160.0, 140.0),
        "wrapped Frame outside parent must expand by 40px on all sides"
    );
    assert_eq!(wrapped_out_title, "Frame 4");
}

#[test]
fn frame_title_hides_when_zoomed_out_past_threshold() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_frame_with_children(
        Some("surf"),
        "small-frame",
        "Small Frame",
        "a0",
        [100.0, 120.0, 300.0, 80.0],
        &[],
        20,
    )
    .unwrap();

    let (_platform, app, win, hw) = start_edgeless(state, 640, 480, (0.0, 0.0), 0.5);
    let visible_at_half = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                v.edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "small-frame")
                    .and_then(|i| i.title_pill_rect)
                    .is_some()
            })
        })
        .unwrap();
    assert!(visible_at_half, "22 / 0.5 = 44 < 80: title must be visible");

    // Zoomed out past threshold (22 / 0.25 = 88 >= 80) and exact boundary (22 / 0.275 = 80 >= 80).
    for zoom in [0.25_f32, 0.275_f32] {
        app.update(|cx| win.update(cx, |v, _, cx| v.set_edgeless_camera(0.0, 0.0, zoom, cx)))
            .unwrap();
        hw.request_frame();
        if (zoom - 0.25).abs() < 0.001 {
            maybe_save_png(&app, win, "zoom-out-hide.png");
        }
        let pill = app
            .update(|cx| {
                win.read_with(cx, |v, _| {
                    v.edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "small-frame")
                        .and_then(|i| i.title_pill_rect)
                })
            })
            .unwrap();
        assert!(
            pill.is_none(),
            "zoom={zoom} (22 / zoom = {} >= 80): title must be hidden",
            22.0 / zoom
        );
    }
}

#[test]
fn frame_tool_creates_sequential_frame_n_plus_1_titles() {
    let state = empty_edgeless_doc();

    let (_platform, app, win, hw) = start_edgeless(state, 640, 480, (0.0, 0.0), 1.0);
    for (idx, expected) in ["Frame 1", "Frame 2"].into_iter().enumerate() {
        let offset = (idx as f32) * 260.0;
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                v.set_edgeless_authoring_tool(EdgelessTool::Frame);
            })
        })
        .unwrap();
        let start = point(px(40.0 + offset), px(60.0));
        let end = point(px(240.0 + offset), px(200.0));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: start,
            click_count: 1,
            ..Default::default()
        }));
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: end,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: end,
            click_count: 1,
            ..Default::default()
        }));
        hw.request_frame();
        let title = app
            .update(|cx| {
                win.read_with(cx, |v, _| {
                    let id = v.edgeless_selection().iter().next().unwrap().clone();
                    assert!(
                        v.edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .any(|i| i.id == id && i.kind == SpatialItemKind::Frame)
                    );
                    frame_title_of(v, &id).unwrap()
                })
            })
            .unwrap();
        assert_eq!(title, expected);
    }
}

#[test]
fn frame_title_over_note_header_fold_button_wins_press() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();

    // Frame (`a0`, slot 0) whose title pill (`x = 60..120, y = 52..74`) sits directly over
    // Note (`a5`, slot 1)'s top-left fold toggle button (`y = 40..88`).
    page.add_frame_with_children(
        Some("surf"),
        "frame-1",
        "Frame 1",
        "a0",
        [60.0, 78.0, 320.0, 200.0],
        &[],
        20,
    )
    .unwrap();
    page.add_block(
        "note-1",
        BlockSpec::Note {
            xywh: Some("[60,40,260,140]".into()),
        },
        Some("root"),
        None,
        30,
    )
    .unwrap();
    page.set_block_prop(
        "note-1",
        "prop:index",
        SessionValue::Any(Any::String("a5".into())),
        30,
    )
    .unwrap();
    page.add_block(
        "note-1-p",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Note body".into(),
        },
        Some("note-1"),
        None,
        31,
    )
    .unwrap();

    let (_platform, app, win, hw) = start_edgeless(state, 640, 480, (0.0, 0.0), 1.0);
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
        .unwrap();
    let toggle_bounds = snap
        .elements
        .get("edgeless.note.note-1.header.toggle")
        .expect("note-1 header fold toggle must be mounted")
        .bounds;
    let toggle_screen = point(
        px(toggle_bounds.x + toggle_bounds.width * 0.5),
        px(toggle_bounds.y + toggle_bounds.height * 0.5),
    );
    let (toggle_wx, toggle_wy) = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                let w = v
                    .edgeless
                    .camera
                    .screen_to_world(toggle_screen, point(px(0.0), px(0.0)));
                let pill = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "frame-1")
                    .and_then(|i| i.title_pill_rect)
                    .expect("frame-1 title pill");
                let (wx, wy): (f32, f32) = (w.x.into(), w.y.into());
                assert!(
                    wx >= pill.x && wx <= pill.right() && wy >= pill.y && wy <= pill.bottom(),
                    "test setup: fold toggle ({wx}, {wy}) must lie inside frame-1 pill {pill:?}"
                );
                (wx, wy)
            })
        })
        .unwrap();

    // Clicking the fold button covered by Frame 1's title pill must select Frame 1 and NOT fold Note 1.
    click_world(&app, win, &hw, toggle_wx, toggle_wy, 1);
    let (sel, note_folded) = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                let folded = v
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.root.as_ref())
                    .and_then(|r| find_frame(r, "note-1"))
                    .and_then(|n| n.props.get("prop:collapsed"))
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                (v.edgeless_selection().clone(), folded)
            })
        })
        .unwrap();
    assert!(
        sel.contains("frame-1") && !sel.contains("note-1"),
        "clicking Frame title over Note header fold button must select frame-1, got {sel:?}"
    );
    assert!(
        !note_folded,
        "clicking Frame title over Note header fold button must NOT fold note-1"
    );
}

#[test]
fn frame_title_over_active_note_database_clears_database_hover() {
    use super::active_note_database_tests::{DB, edit_database_note};
    use blocksuite_editor::database::DatabaseAuthoringHitKind;

    let (handles, _note_id) = edit_database_note(1.0);
    let (app, win, hw) = (&handles.1, handles.2, &handles.3);
    let cell = app
        .update(|cx| {
            let v = win.read(cx).unwrap();
            let (_, layout, transform) = v.active_overlay_target()?;
            let b = layout.block(DB)?;
            let hit = v.flow.database_authoring_hits(DB).iter().find(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::EditCell { ref col_type, .. } if col_type == "title"
                )
            })?;
            Some(transform?.rect_to_screen(&hit.rect.translated(b.x, b.y)))
        })
        .expect("database title cell hit");
    let cell_pt = point(px(cell.x + cell.w * 0.5), px(cell.y + cell.h * 0.5));

    // Uncovered database cell activates database hover.
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: cell_pt,
        ..Default::default()
    }));
    hw.request_frame();
    let hovered_before = app
        .update(|cx| win.read_with(cx, |v, _| v.database_hover.block_id.is_some()))
        .unwrap();
    assert!(
        hovered_before,
        "uncovered Active Note database cell must activate database hover"
    );

    // Add a Frame at a LOWER paint index (`a0`, before the Active Note) whose title pill covers `cell_pt`.
    let (wx, wy) = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                let w = v
                    .edgeless
                    .camera
                    .screen_to_world(cell_pt, v.canvas_origin());
                (f32::from(w.x), f32::from(w.y))
            })
        })
        .unwrap();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let zoom = v.edgeless.camera.zoom;
            let frame_y = wy + 15.0 / zoom;
            let commit = v
                .page_mut()
                .ok()
                .and_then(|page| {
                    page.structural_edit(900, |page| {
                        page.add_frame_with_children(
                            None,
                            "frame-cover",
                            "Cover Frame",
                            "a0",
                            [(wx - 20.0) as f64, frame_y as f64, 320.0, 200.0],
                            &[],
                            900,
                        )?;
                        Ok(())
                    })
                    .ok()
                    .flatten()
                })
                .expect("add covering frame");
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    hw.request_frame();

    // Confirm the lower-slot Frame's title pill covers `(wx, wy)`.
    let pill_hits = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                v.edgeless
                    .authoring
                    .hit_test_frame_title_pill(wx, wy)
                    .is_some_and(|i| i.id == "frame-cover")
            })
        })
        .unwrap();
    assert!(
        pill_hits,
        "test setup: frame-cover title pill must cover database cell at ({wx}, {wy})"
    );

    // Hovering the database cell covered by the Frame title pill must clear database hover.
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: cell_pt,
        ..Default::default()
    }));
    hw.request_frame();
    let (has_block, has_target, cursor) = app
        .update(|cx| {
            win.read_with(cx, |v, _| {
                (
                    v.database_hover.block_id.is_some(),
                    v.database_hover.target.is_some(),
                    v.database_hover_cursor(),
                )
            })
        })
        .unwrap();
    assert!(
        !has_block && !has_target && cursor.is_none(),
        "Frame title pill over Active Note database must clear database hover, got block={has_block} target={has_target} cursor={cursor:?}"
    );
}
