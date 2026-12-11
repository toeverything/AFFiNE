#![cfg(not(target_family = "wasm"))]

use std::rc::Rc;

use blocksuite_playground_doc::schema::{
    BlockSpec, ConnectorEndpointSpec, MindmapNodeSpec, SurfaceElementSpec,
};
use ui::{
    AppContext, Background, Bounds, ClipboardEntry, HeadlessPlatform, HeadlessWindow, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScenePath,
    WindowBounds, WindowOptions, point, px, size,
};
use y_octo::{Any, SessionValue};

use super::{
    WorldRect, active_note_interaction_tests::undo,
    edgeless_toolbar_tests::build_edgeless_toolbar_test_doc,
};
use crate::{HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView};

const ROOT: &str = "audit-0";
const MAP: &str = "audit-tree";

#[derive(Clone, Copy, PartialEq)]
enum Tree {
    Small,
    /// The small tree with the subtree under `audit-4` left of its parent.
    Folded,
    /// 1,023 nodes with branches in the given mindmap style.
    Large(i32),
}

struct Canvas {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    window: HeadlessWindow,
}

impl Canvas {
    fn new(tree: Tree) -> Self {
        let large = matches!(tree, Tree::Large(_));
        let folded = tree == Tree::Folded;
        let platform = HeadlessPlatform::new(1280, 800, 1.);
        let app = ui::Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let mut doc = build_edgeless_toolbar_test_doc();
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.structural_edit(500, |page| {
            let small = [
                (120, 240, None),
                (360, 240, Some(0)),
                (350, 420, Some(0)),
                (570, 240, Some(1)),
                (if folded { 90 } else { 2280 }, 420, Some(2)),
                (if folded { 20 } else { 2500 }, 420, Some(4)),
            ];
            let mut nodes = Vec::new();
            for i in 0..if large { 1023 } else { small.len() } {
                let (x, y, parent) = if large {
                    (
                        if i == 0 { 750 } else { 930 + (i % 5) * 125 },
                        if i == 0 { 240 } else { 30 + i * 45 },
                        i.checked_sub(1).map(|p| p / 3),
                    )
                } else {
                    small[i]
                };
                let id = format!("audit-{i}");
                let index = format!("s{i:05}");
                page.add_surface_element(
                    "surf",
                    id.clone(),
                    &index,
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: format!("[{x},{y},100,40]"),
                        seed: 42,
                        filled: true,
                        text: Some(format!("Branch {i}")),
                    },
                    501,
                )?;
                nodes.push((
                    id,
                    MindmapNodeSpec {
                        index,
                        parent: parent.map(|p| format!("audit-{p}")),
                        collapsed: false,
                    },
                ));
            }
            page.add_surface_element(
                "surf",
                MAP,
                "s99999",
                SurfaceElementSpec::Mindmap {
                    seed: 43,
                    layout_type: 0,
                    style: match tree {
                        Tree::Large(style) => style,
                        _ => 1,
                    },
                    children: nodes,
                },
                502,
            )?;
            if !large {
                page.add_surface_element(
                    "surf",
                    "cross-branch",
                    "z1",
                    SurfaceElementSpec::Connector {
                        mode: 2,
                        seed: 24,
                        source: ConnectorEndpointSpec::element("audit-3", Some([1., 0.5])),
                        target: ConnectorEndpointSpec::element("audit-2", Some([1., 0.5])),
                        text: None,
                        label_xywh: None,
                    },
                    503,
                )?;
                page.add_block(
                    "mindmap-note",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    504,
                )?;
                page.add_block(
                    "mindmap-reference",
                    BlockSpec::SurfaceRef {
                        reference: MAP.into(),
                        ref_flavour: "affine:surface".into(),
                        caption: String::new(),
                    },
                    Some("mindmap-note"),
                    None,
                    505,
                )?;
            }
            Ok(())
        })
        .unwrap();
        page.stop_capturing().unwrap();
        let win = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(1280.), px(800.)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            PlaygroundOptions {
                                mode: PlaygroundMode::Edgeless,
                                theme: PlaygroundTheme::Light,
                                ..Default::default()
                            },
                            cx,
                        );
                        view.set_document(doc, cx);
                        view.set_edgeless_camera(0., 0., 1., cx);
                        view
                    })
                },
            )
            .unwrap()
        });
        let window = platform.windows().into_iter().next().unwrap();
        let canvas = Self {
            platform,
            app,
            win,
            window,
        };
        canvas.frame();
        canvas
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        self.app.update(|cx| self.win.update(cx, f)).unwrap()
    }

    fn frame(&self) {
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn position(&self, x: f32, y: f32) -> Point<Pixels> {
        self.update(|view, _, _| {
            view.edgeless_camera()
                .world_to_screen(point(px(x), px(y)), view.canvas_rect_cached().0)
        })
    }

    fn select(&self, id: &str) {
        self.update(|view, _, cx| view.edgeless_set_selection([id.to_owned()], cx));
        self.frame();
    }

    fn mouse_move(&self, position: Point<Pixels>, drag: bool) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: drag.then_some(MouseButton::Left),
                modifiers: Default::default(),
            }));
    }

    fn press(&self, position: Point<Pixels>) {
        self.mouse_move(position, false);
        self.frame();
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                first_mouse: false,
                click_count: 1,
                modifiers: Default::default(),
            }));
        self.frame();
    }

    fn release(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Default::default(),
            }));
        self.frame();
    }

    fn rect(&self, id: &str) -> Option<WorldRect> {
        self.update(|view, _, _| {
            view.edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == id)
                .map(|item| item.rect)
        })
    }

    fn branch_paths(&self) -> Vec<ScenePath> {
        let colors = ["purpleMedium", "magentaMedium"].map(|color| {
            Background::from(
                PlaygroundTheme::Light
                    .css_var(&format!("--affine-v2-edgeless-palette-medium-{color}"))
                    .unwrap(),
            )
        });
        self.update(|_, window, _| {
            window
                .rendered_scene()
                .paths
                .iter()
                .filter(|path| colors.contains(&path.color))
                .cloned()
                .collect()
        })
    }
}

#[test]
fn unrelated_drag_reuses_mindmap_meshes() {
    let canvas = Canvas::new(Tree::Small);
    let branch_meshes = || {
        canvas
            .branch_paths()
            .into_iter()
            .map(|path| path.vertices.id())
            .collect::<Vec<_>>()
    };
    let original = canvas.rect("shape-b").unwrap();
    let bounds = canvas.rect(MAP);
    canvas.select("shape-b");
    let start = canvas.position(750., 210.);
    canvas.press(start);
    let meshes = branch_meshes();
    assert!(!meshes.is_empty());
    canvas.mouse_move(point(start.x + px(20.), start.y - px(35.)), true);
    canvas.frame();
    assert_ne!(canvas.rect("shape-b"), Some(original));
    assert_eq!(canvas.rect(MAP), bounds);
    assert_eq!(branch_meshes(), meshes);
}

#[test]
fn subtree_detach_retargets_cross_branch_connector_and_undo_restores_geometry() {
    let canvas = Canvas::new(Tree::Small);
    let original = ["audit-1", "audit-3", "audit-2"].map(|id| canvas.rect(id).unwrap());
    let endpoints = || {
        canvas.update(|view, _, _| {
            let line = &view
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == "cross-branch")
                .unwrap()
                .polyline;
            (*line.first().unwrap(), *line.last().unwrap())
        })
    };
    let before = endpoints();
    canvas.select("audit-1");
    let start = canvas.position(410., 260.);
    canvas.press(start);
    let moved = canvas.position(220., 650.);
    canvas.mouse_move(moved, true);
    canvas.frame();
    assert!(canvas.update(|view, _, _| matches!(
        &view.edgeless.authoring.gesture,
        Some(super::EdgelessGesture::DragMindmapBranch(drag))
            if drag.target == super::MindmapBranchDrop::Detach
    )));
    assert_eq!(
        ["audit-1", "audit-3", "audit-2"].map(|id| canvas.rect(id).unwrap()),
        original
    );
    assert_eq!(endpoints(), before);
    let layout = canvas.update(|view, _, _| view.edgeless.cached_surface_layouts().unwrap());
    canvas.release(moved);
    assert_eq!(canvas.rect("audit-1").unwrap().x, original[0].x - 190.);
    assert_eq!(canvas.rect("audit-1").unwrap().y, original[0].y + 390.);
    let [source, target] = ["audit-3", "audit-2"].map(|id| canvas.rect(id).unwrap());
    assert_eq!(
        endpoints(),
        (
            (source.right(), source.center().1),
            (target.right(), target.center().1)
        )
    );
    assert_ne!(endpoints().0, before.0);
    let after = canvas.update(|view, _, _| view.edgeless.cached_surface_layouts().unwrap());
    assert!(!Rc::ptr_eq(&layout, &after));
    undo(&canvas.app, canvas.win);
    canvas.frame();
    assert_eq!(
        ["audit-1", "audit-3", "audit-2"].map(|id| canvas.rect(id).unwrap()),
        original
    );
    assert_eq!(endpoints(), before);
}

#[test]
fn cached_mindmap_draws_newly_visible_branches_in_canvas_reference_and_png() {
    let canvas = Canvas::new(Tree::Small);
    let scene = || {
        canvas.update(|view, _, _| {
            (
                view.doc_rev,
                view.edgeless.cached_surface_layouts().unwrap(),
            )
        })
    };
    let (doc_rev, layout) = scene();
    let far = canvas.rect("audit-5").unwrap();
    let full = canvas.rect(MAP).unwrap();
    assert!(full.contains_rect(far));
    let far_branch_at = |x: f32, y: f32| {
        canvas.branch_paths().iter().any(|path| {
            path.clipped_bounds()
                .contains(&point(ui::ScaledPixels(x), ui::ScaledPixels(y)))
        })
    };
    canvas.update(|view, _, cx| view.set_edgeless_camera(2180., 300., 1.25, cx));
    canvas.frame();
    let (after_rev, after_layout) = scene();
    assert_eq!(after_rev, doc_rev);
    assert!(Rc::ptr_eq(&layout, &after_layout));
    assert_eq!(canvas.rect(MAP), Some(full));
    let midpoint = canvas.position(2440., 440.);
    assert!(far_branch_at(f32::from(midpoint.x), f32::from(midpoint.y)));

    canvas.update(|view, _, cx| {
        view.set_edgeless_camera(0., 0., 1., cx);
        view.edgeless_set_selection([ROOT.to_owned()], cx);
    });
    canvas.frame();
    canvas.update(|view, window, cx| view.edgeless_copy_as_image(window, cx));
    canvas.frame();
    let item = canvas.app.update(|cx| cx.read_from_clipboard()).unwrap();
    let [ClipboardEntry::Image(png)] = &item.entries[..] else {
        panic!("expected an exported PNG")
    };
    let rgba = image::load_from_memory_with_format(&png.bytes, image::ImageFormat::Png)
        .unwrap()
        .to_rgba8();
    assert!(
        rgba.enumerate_pixels()
            .any(|(x, _, p)| x > rgba.width() * 9 / 10
                && p[0] > p[1].saturating_add(20)
                && p[2] > p[1].saturating_add(20))
    );

    canvas.update(|view, _, cx| view.set_mode_immediate(PlaygroundMode::Page, cx));
    canvas.frame();
    assert!(
        canvas.branch_paths().iter().any(|path| {
            let visible = path.clipped_bounds();
            path.bounds.size.width.0 > 4. && visible.size.width.0 > 4.
        }),
        "the page reference must draw branches in the thumbnail"
    );
}

#[test]
fn reparented_branch_draws_from_its_new_parent() {
    let canvas = Canvas::new(Tree::Small);
    let shapes = || {
        canvas
            .branch_paths()
            .into_iter()
            .map(|path| path.bounds)
            .collect::<Vec<_>>()
    };
    let original = shapes();
    assert!(!original.is_empty());
    canvas.update(|view, _, cx| {
        view.edit_document(cx, |doc| {
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.update_mindmap_children(
                "surf",
                MAP,
                &[(
                    "audit-3".into(),
                    MindmapNodeSpec {
                        index: "s00003".into(),
                        parent: Some("audit-2".into()),
                        collapsed: false,
                    },
                )],
                &[],
                700,
            )
            .unwrap();
        })
    });
    canvas.frame();
    let updated = shapes();
    assert_eq!(updated.len(), original.len());
    let via_new_parent = canvas.position(510., 350.);
    assert!(updated.iter().any(|bounds| bounds.contains(&point(
        ui::ScaledPixels(f32::from(via_new_parent.x)),
        ui::ScaledPixels(f32::from(via_new_parent.y)),
    ))));
    undo(&canvas.app, canvas.win);
    canvas.frame();
    assert_eq!(shapes(), original);
}

#[test]
fn mindmap_rotation_and_collapse_update_edges_then_undo_restores_them() {
    let canvas = Canvas::new(Tree::Small);
    let before: Vec<_> = canvas
        .branch_paths()
        .into_iter()
        .map(|path| path.bounds)
        .collect();
    canvas.update(|view, _, cx| {
        view.edit_document(cx, |doc| {
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.update_surface_element_fields(
                "surf",
                "audit-3",
                vec![(
                    "rotate".into(),
                    SessionValue::Any(Any::Float64(35.0.into())),
                )],
                700,
            )
            .unwrap();
            page.stop_capturing().unwrap();
        })
    });
    canvas.frame();
    let rotated: Vec<_> = canvas
        .branch_paths()
        .into_iter()
        .map(|path| path.bounds)
        .collect();
    assert_eq!(rotated.len(), before.len());
    assert_ne!(rotated, before);
    canvas.select("audit-1");
    canvas.update(|view, _, cx| assert!(view.edgeless_toggle_mindmap_collapse(cx)));
    canvas.frame();
    assert!(canvas.rect("audit-3").is_none());
    assert!(
        canvas
            .branch_paths()
            .iter()
            .any(|path| path.bounds.size.width.0 < 10.)
    );
    canvas.update(|view, _, cx| assert!(view.edgeless_toggle_mindmap_collapse(cx)));
    canvas.frame();
    assert!(canvas.rect("audit-3").is_some());
    undo(&canvas.app, canvas.win);
    canvas.frame();
    assert!(canvas.rect("audit-3").is_none());
}

#[test]
fn whole_mindmap_selection_and_png_follow_drawn_branches_not_curve_controls() {
    let cases = [
        (Tree::Small, false, (1280, 143)),
        (Tree::Small, true, (1280, 157)),
        (Tree::Folded, false, (720, 285)),
        (Tree::Folded, true, (722, 311)),
    ];
    for (tree, rotated, size) in cases {
        let canvas = Canvas::new(tree);
        if rotated {
            canvas.update(|view, _, cx| {
                view.edit_document(cx, |doc| {
                    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                    page.update_surface_element_fields(
                        "surf",
                        "audit-3",
                        vec![(
                            "rotate".into(),
                            SessionValue::Any(Any::Float64(35.0.into())),
                        )],
                        700,
                    )
                    .unwrap();
                })
            });
            canvas.frame();
        }
        canvas.select(MAP);
        canvas.update(|view, window, cx| view.edgeless_copy_as_image(window, cx));
        canvas.frame();
        let item = canvas.app.update(|cx| cx.read_from_clipboard()).unwrap();
        let [ClipboardEntry::Image(png)] = &item.entries[..] else {
            panic!("expected an exported PNG")
        };
        let rgba = image::load_from_memory_with_format(&png.bytes, image::ImageFormat::Png)
            .unwrap()
            .to_rgba8();
        assert_eq!(
            (rgba.width(), rgba.height()),
            size,
            "folded {}, rotated {rotated}",
            tree == Tree::Folded
        );
    }
}

#[test]
fn orthogonal_root_drag_translates_routes_with_full_layout_pixels() {
    let canvas = Canvas::new(Tree::Large(2));
    canvas.select(ROOT);
    let start = canvas.position(790., 260.);
    canvas.press(start);
    let render = || canvas.update(|_, window, _| window.render_to_image().unwrap());
    for step in 1..=4 {
        let moved = point(start.x + px((step * 9 + 3) as f32), start.y + px(5.));
        canvas.mouse_move(moved, true);
        canvas.frame();
        let translated = render();
        // A theme change drops the previous layout, so the next frame routes every branch.
        for theme in [PlaygroundTheme::Dark, PlaygroundTheme::Light] {
            canvas.update(|view, _, cx| view.set_theme(theme, cx));
            canvas.frame();
        }
        let routed = render();
        let differences = translated
            .pixels()
            .zip(routed.pixels())
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(differences, 0, "displacement {step}");
    }
    canvas.release(point(start.x + px(39.), start.y + px(5.)));
}
