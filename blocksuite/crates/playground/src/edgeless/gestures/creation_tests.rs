//! Where the Note tool, the Text tool, and a double click on the empty canvas create their elements,
//! against BlockSuite `0.27.5` `NoteTool`, `TextTool`, and `DblClickAddEdgelessText`.

use std::collections::BTreeMap;

use blocksuite_editor::edgeless::parse_xywh;
use blocksuite_playground_doc::{
    read::{BlockContent, NoteDisplayMode, PageSnapshot},
    schema::{
        BlockSpec, ConnectorEndpointSpec, MindmapNodeSpec, ParagraphType, SurfaceElementSpec,
    },
};
use ui::{
    AppContext, HeadlessPlatform, HeadlessWindow, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, WindowHandle, point, px,
};
use y_octo::{Any, SessionValue};

use super::{EdgelessTool, note_collapse, note_collapsed_height, rotate_point_around};
use crate::{
    FormFactor, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView,
    room_client::DocState,
};

const EMPTY: (f32, f32) = (1400.0, -200.0);

fn shape(xywh: &str) -> SurfaceElementSpec {
    SurfaceElementSpec::Shape {
        shape_type: "rect".into(),
        xywh: xywh.into(),
        seed: 7,
        filled: true,
        text: None,
    }
}

/// A Note, a Shape, a Frame, a Group of two Shapes, a two-node Mind Map, a level and a diagonal
/// free Connector, two Brush strokes and a Highlighter stroke, a triangle, and a Shape turned by
/// 30°.
fn scene() -> DocState {
    let mut state = DocState::new("w", 903).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Creation", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    let root = BlockSpec::Page {
        title: "Creation".into(),
    };
    page.add_block("root", root, None, None, 1).unwrap();
    page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
        .unwrap();
    let note = BlockSpec::Note {
        xywh: Some("[0,0,400,160]".into()),
    };
    page.add_block("n1", note, Some("root"), None, 3).unwrap();
    let edgeless_only = Any::String(NoteDisplayMode::EdgelessOnly.as_str().into());
    page.set_block_prop(
        "n1",
        "prop:displayMode",
        SessionValue::Any(edgeless_only),
        4,
    )
    .unwrap();
    let paragraph = BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: "alpha beta gamma".into(),
    };
    page.add_block("n1-p", paragraph, Some("n1"), None, 5)
        .unwrap();
    let frame = BlockSpec::Frame {
        title: "Frame".into(),
        xywh: Some("[0,400,600,300]".into()),
        presentation_index: None,
    };
    page.add_block("f1", frame, Some("surf"), None, 6).unwrap();
    for (id, index, xywh) in [
        ("s1", "a1", "[600,0,200,120]"),
        ("s2", "a2", "[800,400,100,80]"),
        ("s3", "a3", "[1000,600,100,80]"),
        ("s4", "a9", "[1200,600,200,100]"),
        ("m1", "a5", "[0,900,140,50]"),
        ("m2", "a6", "[300,1000,100,40]"),
    ] {
        page.add_surface_element("surf", id, index, shape(xywh), 7)
            .unwrap();
    }
    let group = SurfaceElementSpec::Group {
        seed: 8,
        title: "Group".into(),
        children: vec!["s2".into(), "s3".into()],
    };
    page.add_surface_element("surf", "g1", "a4", group, 8)
        .unwrap();
    let node = |index: &str, parent: Option<&str>| MindmapNodeSpec {
        index: index.into(),
        parent: parent.map(Into::into),
        collapsed: false,
    };
    let mindmap = SurfaceElementSpec::Mindmap {
        seed: 9,
        style: 1,
        layout_type: 0,
        children: vec![
            ("m1".into(), node("a0", None)),
            ("m2".into(), node("a1", Some("m1"))),
        ],
    };
    page.add_surface_element("surf", "mm", "a7", mindmap, 9)
        .unwrap();
    let connector = SurfaceElementSpec::Connector {
        mode: 0,
        seed: 10,
        source: ConnectorEndpointSpec::point(600.0, 800.0),
        target: ConnectorEndpointSpec::point(900.0, 800.0),
        text: None,
        label_xywh: None,
    };
    page.add_surface_element("surf", "c1", "a8", connector, 10)
        .unwrap();
    let s5 = SurfaceElementSpec::Shape {
        shape_type: "triangle".into(),
        xywh: "[1600,0,200,120]".into(),
        seed: 7,
        filled: true,
        text: None,
    };
    page.add_surface_element("surf", "s5", "aD", s5, 10)
        .unwrap();
    let c2 = SurfaceElementSpec::Connector {
        mode: 0,
        seed: 12,
        source: ConnectorEndpointSpec::point(2000.0, 100.0),
        target: ConnectorEndpointSpec::point(2100.0, 200.0),
        text: None,
        label_xywh: None,
    };
    page.add_surface_element("surf", "c2", "aA", c2, 10)
        .unwrap();
    let diagonal = || vec![vec![0.0, 0.0, 0.5], vec![100.0, 100.0, 0.5]];
    let b1 = SurfaceElementSpec::Brush {
        seed: 13,
        points: diagonal(),
        xywh: "[2300,100,100,100]".into(),
    };
    page.add_surface_element("surf", "b1", "aB", b1, 10)
        .unwrap();
    let b2 = SurfaceElementSpec::Brush {
        seed: 15,
        points: vec![vec![0.0, 0.0, 0.5], vec![60.0, 80.0, 0.5]],
        xywh: "[3000,0,60,80]".into(),
    };
    page.add_surface_element("surf", "b2", "aE", b2, 10)
        .unwrap();
    let h1 = SurfaceElementSpec::Highlighter {
        seed: 14,
        points: diagonal(),
        xywh: "[2600,100,100,100]".into(),
    };
    page.add_surface_element("surf", "h1", "aC", h1, 10)
        .unwrap();
    let turn = SessionValue::Any(Any::Integer(30));
    page.set_surface_element_field("surf", "s4", "rotate", turn, 11)
        .unwrap();
    state
}

struct Canvas {
    platform: std::rc::Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    win: WindowHandle<PlaygroundView>,
    hw: HeadlessWindow,
}

impl Canvas {
    fn open() -> Self {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let options = PlaygroundOptions {
                            mode: PlaygroundMode::Edgeless,
                            ..Default::default()
                        };
                        let mut view = PlaygroundView::with_options(options, cx);
                        view.set_document(scene(), cx);
                        view
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        Self {
            platform,
            app,
            win,
            hw,
        }
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        let out = self.app.update(|cx| self.win.update(cx, f)).unwrap();
        self.hw.request_frame();
        out
    }

    /// Put `world` 400 × 300 px into the canvas at `zoom` and return its window position.
    fn aim(&self, world: (f32, f32), zoom: f32) -> Point<Pixels> {
        self.update(|v, _, cx| {
            v.set_edgeless_camera(world.0 - 400.0 / zoom, world.1 - 300.0 / zoom, zoom, cx)
        });
        self.update(|v, w, _| {
            let (origin, _) = v.canvas_rect(w);
            v.edgeless
                .camera
                .world_to_screen(point(px(world.0), px(world.1)), origin)
        })
    }

    /// The world point under a window position.
    fn world(&self, at: Point<Pixels>) -> (f32, f32) {
        self.update(|v, w, _| {
            let (origin, _) = v.canvas_rect(w);
            let p = v.edgeless.camera.screen_to_world(at, origin);
            (f32::from(p.x), f32::from(p.y))
        })
    }

    fn input(&self, event: PlatformInput) {
        self.hw.dispatch_input(event);
        self.platform.run_until_parked();
        self.hw.request_frame();
    }

    fn press(&self, at: Point<Pixels>, click_count: usize) {
        self.input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        }));
        self.input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count,
        }));
    }

    fn double_click(&self, at: Point<Pixels>) {
        self.press(at, 1);
        self.press(at, 2);
    }

    fn drag(&self, from: Point<Pixels>, to: Point<Pixels>) {
        self.input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: from,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        for t in [0.5, 1.0] {
            let at = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            self.input(PlatformInput::MouseMove(MouseMoveEvent {
                position: at,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        }
        self.input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: to,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
    }

    fn blocks(&self) -> BTreeMap<String, String> {
        self.update(|v, _, _| flavours(v.page_snapshot().unwrap()))
    }

    /// The one block that the step added, with its flavour.
    fn added(&self, before: &BTreeMap<String, String>) -> Vec<(String, String)> {
        let after = self.blocks();
        after
            .into_iter()
            .filter(|(id, flavour)| !before.contains_key(id) && flavour != "affine:paragraph")
            .collect()
    }
}

fn flavours(snapshot: &PageSnapshot) -> BTreeMap<String, String> {
    snapshot
        .root
        .iter()
        .flat_map(|root| root.walk())
        .map(|node| (node.id.clone(), node.flavour.clone()))
        .collect()
}

fn xywh(v: &PlaygroundView, id: &str) -> [f32; 4] {
    let snapshot = v.page_snapshot().unwrap();
    let node = snapshot.block(id).unwrap();
    let raw = match &node.content {
        BlockContent::Note { xywh, .. } | BlockContent::EdgelessText { xywh } => xywh,
        other => panic!("{id}: {other:?}"),
    };
    let r = parse_xywh(raw).unwrap();
    [r.x, r.y, r.w, r.h]
}

fn assert_close(name: &str, got: [f32; 4], want: [f32; 4]) {
    assert!(
        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01),
        "{name}: {got:?} != {want:?}"
    );
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Click,
    /// Drag by a window distance from the aimed point.
    Drag(f32, f32),
}

#[test]
fn note_and_text_tools_place_new_elements_like_blocksuite() {
    use Input::{Click, Drag};
    for (tool, input, zoom) in [
        (EdgelessTool::Note, Click, 1.0),
        (EdgelessTool::Note, Click, 0.53),
        (EdgelessTool::Note, Click, 2.0),
        (EdgelessTool::Note, Drag(180.0, 110.0), 1.0),
        (EdgelessTool::Note, Drag(180.0, 110.0), 0.53),
        (EdgelessTool::Note, Drag(180.0, 110.0), 2.0),
        (EdgelessTool::Note, Drag(-300.0, -80.0), 1.0),
        (EdgelessTool::Note, Drag(600.0, 80.0), 1.0),
        (EdgelessTool::Text, Click, 1.0),
        (EdgelessTool::Text, Click, 0.53),
        (EdgelessTool::Text, Click, 2.0),
    ] {
        let name = format!("{tool:?} {input:?} at {zoom}");
        let canvas = Canvas::open();
        let at = canvas.aim(EMPTY, zoom);
        let (wx, wy) = canvas.world(at);
        canvas.update(|v, _, _| v.set_edgeless_authoring_tool(tool));
        let before = canvas.blocks();
        let (drag_w, drag_h) = match input {
            Click => {
                canvas.press(at, 1);
                (0.0, 0.0)
            }
            Drag(dx, dy) => {
                canvas.drag(at, point(at.x + px(dx), at.y + px(dy)));
                (dx / zoom, dy / zoom)
            }
        };
        let added = canvas.added(&before);
        let is_note = tool == EdgelessTool::Note;
        let flavour = if is_note {
            "affine:note"
        } else {
            "affine:edgeless-text"
        };
        assert_eq!(added.len(), 1, "{name}: {added:?}");
        assert_eq!(added[0].1, flavour, "{name}");
        let id = added[0].0.clone();
        let left = wx + drag_w.min(0.0);
        let top = wy + drag_h.min(0.0);
        let (want, collapsed) = if is_note {
            let h = drag_h.abs();
            let frame = [
                left - 30.0,
                top - 40.0,
                drag_w.abs().max(498.0),
                h.max(92.0),
            ];
            (frame, (h > 92.0).then_some(h))
        } else {
            let frame = [
                wx - 25.0 * zoom,
                wy - 25.0 * zoom,
                (50.0 * zoom).max(220.0),
                26.0,
            ];
            (frame, None)
        };
        canvas.update(|v, _, _| {
            assert_close(&name, xywh(v, &id), want);
            let snapshot = v.page_snapshot().unwrap();
            let node = snapshot.block(&id).unwrap();
            assert_eq!(note_collapse(node), collapsed.is_some(), "{name}");
            assert_eq!(
                note_collapsed_height(node).map(|h| h as f32),
                collapsed,
                "{name}"
            );
            assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Select, "{name}");
            assert_eq!(
                v.edgeless.authoring.editing_spatial_block(),
                Some((id.as_str(), is_note)),
                "{name}"
            );
        });
    }
}

#[derive(Clone, Copy, Debug)]
enum Target {
    /// The world point.
    At(f32, f32),
    /// The point this far right of the center of the turned Shape `s4`, along its own x axis.
    TurnedRight(f32),
    /// The title pill of the Frame.
    FrameTitle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    /// An `affine:edgeless-text` centered on the pointer, in edit.
    NewText,
    /// The Note or EdgelessText rich text of the item, in edit.
    EditBlock(&'static str, bool),
    /// The label or title of the item, in edit.
    EditLabel(&'static str),
    /// A word of the edited Note selected.
    SelectWord(&'static str),
    Nothing,
}

#[derive(Clone, Copy, Debug)]
enum Setup {
    None,
    EditNote,
    ReadOnly,
    Phone,
}

#[test]
fn double_click_adds_text_only_where_blocksuite_picks_nothing() {
    use Outcome::*;
    for (target, zoom, setup, outcome) in [
        (Target::At(EMPTY.0, EMPTY.1), 1.0, Setup::None, NewText),
        (Target::At(EMPTY.0, EMPTY.1), 0.53, Setup::None, NewText),
        (Target::At(EMPTY.0, EMPTY.1), 2.0, Setup::None, NewText),
        (Target::At(EMPTY.0, EMPTY.1), 1.0, Setup::EditNote, NewText),
        (Target::At(EMPTY.0, EMPTY.1), 1.0, Setup::Phone, NewText),
        (Target::At(EMPTY.0, EMPTY.1), 1.0, Setup::ReadOnly, Nothing),
        (
            Target::At(200.0, 100.0),
            1.0,
            Setup::None,
            EditBlock("n1", true),
        ),
        (
            Target::At(80.0, 38.0),
            1.0,
            Setup::EditNote,
            SelectWord("n1"),
        ),
        (Target::At(700.0, 60.0), 1.0, Setup::None, EditLabel("s1")),
        (Target::At(750.0, 800.0), 1.0, Setup::None, EditLabel("c1")),
        (Target::FrameTitle, 1.0, Setup::None, EditLabel("f1")),
        (Target::At(300.0, 550.0), 1.0, Setup::None, Nothing),
        (Target::At(950.0, 550.0), 1.0, Setup::None, Nothing),
        (Target::At(200.0, 960.0), 1.0, Setup::None, Nothing),
        // BlockSuite `getElementByPoint` (`controller.ts:147–169`) takes an element in two steps:
        // its bound must strictly overlap the box of 5 around the point (`grid.ts:349–355`,
        // `math.ts:301–304`), and then the point must hit it with `hitThreshold: 10`. The level
        // edge of `s1` ends at x = 800, so the box limits its margin to 5 at every zoom.
        (Target::At(803.0, 60.0), 1.0, Setup::None, Nothing),
        (Target::At(805.0, 60.0), 1.0, Setup::None, NewText),
        (Target::At(804.0, 60.0), 0.53, Setup::None, Nothing),
        (Target::At(806.0, 60.0), 0.53, Setup::None, NewText),
        (Target::At(804.0, 60.0), 2.0, Setup::None, Nothing),
        (Target::At(807.0, 60.0), 2.0, Setup::None, NewText),
        // Past a corner the distance to the corner decides (`gfx/math.ts:381–393`): 4.24 and
        // 5.12 or 5.66 against the margin of 5 at 200%, for the rectangle `s1` and the
        // triangle `s5`.
        (Target::At(803.0, 123.0), 1.0, Setup::None, Nothing),
        (Target::At(803.0, 123.0), 2.0, Setup::None, Nothing),
        (Target::At(804.0, 124.0), 2.0, Setup::None, NewText),
        (Target::At(1803.0, 123.0), 2.0, Setup::None, Nothing),
        (Target::At(1801.5, 124.9), 2.0, Setup::None, NewText),
        // The bound of the turned `s4` reaches past its sides, so the `10 / zoom` margin of
        // `shape/api/rect.ts:49–53` decides.
        (Target::TurnedRight(105.0), 1.0, Setup::None, Nothing),
        (Target::TurnedRight(115.0), 1.0, Setup::None, NewText),
        (Target::TurnedRight(115.0), 0.53, Setup::None, Nothing),
        (Target::TurnedRight(125.0), 0.53, Setup::None, NewText),
        (Target::TurnedRight(104.0), 2.0, Setup::None, Nothing),
        (Target::TurnedRight(107.0), 2.0, Setup::None, NewText),
        // `connector.ts:320–332`: half the stroke (2) plus 8, past the 7 of a press.
        (Target::At(2050.0, 162.0), 1.0, Setup::None, Nothing),
        (Target::At(2050.0, 165.0), 1.0, Setup::None, NewText),
        // `brush.ts:111–123`: `10 / min(zoom, 1)`, past the 8 of a press for line width 4.
        (Target::At(2350.0, 162.0), 1.0, Setup::None, Nothing),
        (Target::At(2350.0, 167.0), 1.0, Setup::None, NewText),
        (Target::At(2350.0, 170.0), 0.53, Setup::None, Nothing),
        // `isPointOnlines` takes a point strictly inside the margin: 9.2, 10, and 10.8 from
        // the stroke of `b2`.
        (Target::At(3037.0, 34.0), 1.0, Setup::None, Nothing),
        (Target::At(3038.0, 34.0), 1.0, Setup::None, NewText),
        (Target::At(3039.0, 34.0), 1.0, Setup::None, NewText),
        // `highlighter.ts:112–124`: the press of line width 22 takes 17, so only a point past
        // both adds a text.
        (Target::At(2650.0, 160.0), 1.0, Setup::None, Nothing),
        (Target::At(2650.0, 180.0), 1.0, Setup::None, NewText),
    ] {
        let name = format!("{target:?} at {zoom} with {setup:?}");
        let canvas = Canvas::open();
        let world = match target {
            Target::At(x, y) => (x, y),
            Target::TurnedRight(d) => rotate_point_around(1300.0 + d, 650.0, 1300.0, 650.0, 30.0),
            // The title pill keeps its screen size, so read it at the zoom of the case.
            Target::FrameTitle => {
                canvas.aim((300.0, 400.0), zoom);
                canvas.update(|v, _, _| {
                    let item = v.edgeless.authoring.painted_items.iter();
                    let pill = item
                        .filter(|item| item.id == "f1")
                        .find_map(|item| item.title_pill_rect)
                        .expect("frame title pill");
                    pill.center()
                })
            }
        };
        let at = canvas.aim(world, zoom);
        canvas.update(|v, w, cx| match setup {
            Setup::None => {}
            Setup::EditNote => assert!(v.edgeless_begin_inline_edit("n1", w, cx)),
            Setup::ReadOnly => v.set_edgeless_readonly(true, w, cx),
            Setup::Phone => {
                v.set_form_factor(FormFactor::Phone, w, cx);
                v.set_edgeless_readonly(false, w, cx);
            }
        });
        let at = if matches!(setup, Setup::Phone) {
            canvas.aim(world, zoom)
        } else {
            at
        };
        let (wx, wy) = canvas.world(at);
        let before = canvas.blocks();
        canvas.double_click(at);
        let added = canvas.added(&before);
        canvas.update(|v, _, _| {
            let authoring = &v.edgeless.authoring;
            let label = authoring.label_editor().map(|ed| ed.target.item_id());
            match outcome {
                NewText => {
                    assert_eq!(added.len(), 1, "{name}: {added:?}");
                    let (id, flavour) = &added[0];
                    assert_eq!(flavour, "affine:edgeless-text", "{name}");
                    let want = [
                        wx - 25.0 * zoom,
                        wy - 25.0 * zoom,
                        (50.0 * zoom).max(220.0),
                        26.0,
                    ];
                    assert_close(&name, xywh(v, id), want);
                    assert_eq!(
                        authoring.editing_spatial_block(),
                        Some((id.as_str(), false)),
                        "{name}"
                    );
                    if matches!(setup, Setup::Phone) {
                        assert!(v.wants_software_keyboard(), "{name}");
                    }
                }
                EditBlock(id, is_note) => {
                    assert!(added.is_empty(), "{name}: {added:?}");
                    assert_eq!(
                        authoring.editing_spatial_block(),
                        Some((id, is_note)),
                        "{name}"
                    );
                }
                EditLabel(id) => {
                    assert!(added.is_empty(), "{name}: {added:?}");
                    assert_eq!(label, Some(id), "{name}");
                }
                SelectWord(id) => {
                    assert!(added.is_empty(), "{name}: {added:?}");
                    assert_eq!(
                        authoring.editing_spatial_block(),
                        Some((id, true)),
                        "{name}"
                    );
                    let selection = v.editor.selection.as_ref().expect("selection");
                    assert_ne!(selection.anchor, selection.focus, "{name}");
                }
                Nothing => {
                    assert!(added.is_empty(), "{name}: {added:?}");
                    assert_eq!(authoring.editing_spatial_block(), None, "{name}");
                    assert_eq!(label, None, "{name}");
                }
            }
        });
    }
}

#[test]
fn leaving_a_new_empty_text_removes_it_and_keeps_a_new_empty_note() {
    for (tool, kept) in [(EdgelessTool::Select, false), (EdgelessTool::Note, true)] {
        let canvas = Canvas::open();
        let at = canvas.aim(EMPTY, 1.0);
        canvas.update(|v, _, _| v.set_edgeless_authoring_tool(tool));
        let before = canvas.blocks();
        if tool == EdgelessTool::Select {
            canvas.double_click(at);
        } else {
            canvas.press(at, 1);
        }
        let added = canvas.added(&before);
        assert_eq!(added.len(), 1, "{tool:?}: {added:?}");
        canvas.update(|v, w, cx| v.edgeless_commit_inline_edit(w, cx));
        assert_eq!(
            canvas.blocks().contains_key(&added[0].0),
            kept,
            "{tool:?}: {added:?}"
        );
    }
}
