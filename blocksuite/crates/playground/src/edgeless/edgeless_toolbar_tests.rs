//! Interactive CRDT tests and deterministic offscreen PNG evidence for the Edgeless
//! element toolbar, brush/highlighter panel, 4-way quick-connect, MindMap node operations,
//! Frame title pills, remote collaborator presence, and note slicer.

use std::path::PathBuf;

use blocksuite_playground_doc::{
    awareness::AwarenessPayload,
    read::{
        BlockContent, ConnectorMode, EndpointStyle, MindmapLayoutType, MindmapStyle,
        NoteDisplayMode, StrokeStyle, SurfaceElementKind, TextAlign,
    },
    schema::{BlockSpec, MindmapNodeSpec, ParagraphType, SurfaceElementSpec},
};
use ui::{
    AppContext, HeadlessPlatform, KeyDownEvent, Keystroke, Modifiers, PlatformInput,
    audit_frame_snapshot,
};
use y_octo::{Any, SessionValue};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    room_client::DocState,
};

use super::{
    AlignOp, EdgelessElementAction, EdgelessTool, EdgelessToolbarHost, ElementColorSlot,
    ElementSubMenu, QuickConnectDirection, ShapePreset, find_surface_element,
};

pub(super) fn build_edgeless_toolbar_test_doc() -> DocState {
    let mut state = DocState::new("w", 201).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Edgeless Authoring Showcase", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Edgeless Authoring Showcase".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
        .unwrap();

    // Primary Page Note with 3 child paragraphs (for EdgelessNoteHeader + note-slicer).
    page.add_block(
        "note-main",
        BlockSpec::Note {
            xywh: Some("[60,120,280,190]".into()),
        },
        Some("root"),
        None,
        3,
    )
    .unwrap();
    page.add_block(
        "note-p1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H3,
            text: "Sprint Plan".into(),
        },
        Some("note-main"),
        None,
        4,
    )
    .unwrap();
    page.add_block(
        "note-p2",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "First section stays in the top note.".into(),
        },
        Some("note-main"),
        None,
        5,
    )
    .unwrap();
    page.add_block(
        "note-p3",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Second section splits into a new note.".into(),
        },
        Some("note-main"),
        None,
        6,
    )
    .unwrap();

    // Colored Frame placed behind shapes/connectors (`a0`) so shapes and connectors stay unoccluded.
    page.add_frame_with_children(
        Some("surf"),
        "frame-outer",
        "Architecture",
        "a0",
        [390.0, 90.0, 700.0, 260.0],
        &["shape-a", "shape-b", "shape-c"],
        7,
    )
    .unwrap();
    page.set_block_prop(
        "frame-outer",
        "prop:background",
        SessionValue::Any(Any::String("--affine-palette-shape-blue".into())),
        8,
    )
    .unwrap();

    // Shapes & Connector above `frame-outer` (`a1`..`a4`).
    for (id, idx, shape_type, xywh, seed, text, ts) in [
        (
            "shape-a",
            "a1",
            "rect",
            "[420,160,150,84]",
            11,
            "Collect",
            9,
        ),
        (
            "shape-b",
            "a2",
            "ellipse",
            "[660,180,150,84]",
            12,
            "Review",
            10,
        ),
        (
            "shape-c",
            "a3",
            "diamond",
            "[920,140,140,84]",
            13,
            "Ship",
            11,
        ),
    ] {
        page.add_surface_element(
            "surf",
            id,
            idx,
            SurfaceElementSpec::Shape {
                shape_type: shape_type.into(),
                xywh: xywh.into(),
                seed,
                filled: true,
                text: Some(text.into()),
            },
            ts,
        )
        .unwrap();
    }
    page.add_surface_element(
        "surf",
        "conn-1",
        "a4",
        SurfaceElementSpec::Connector {
            mode: 2,
            seed: 14,
            source: blocksuite_playground_doc::schema::ConnectorEndpointSpec::element(
                "shape-a",
                Some([1.0, 0.5]),
            ),
            target: blocksuite_playground_doc::schema::ConnectorEndpointSpec::element(
                "shape-b",
                Some([0.0, 0.5]),
            ),
            text: Some("flow".into()),
            label_xywh: None,
        },
        12,
    )
    .unwrap();
    page.add_frame_with_children(
        Some("surf"),
        "frame-empty",
        "",
        "a5",
        [920.0, 440.0, 220.0, 110.0],
        &[],
        13,
    )
    .unwrap();

    // MindMap with root + 2 children placed in open canvas space clear of Note 2.
    for (id, idx, xywh, seed, text, ts) in [
        ("mm-root", "a6", "[430,520,172,52]", 21, "Mind Root", 14),
        ("mm-c1", "a7", "[670,475,148,48]", 22, "Branch A", 15),
        ("mm-c2", "a8", "[670,555,148,48]", 23, "Branch B", 16),
    ] {
        page.add_surface_element(
            "surf",
            id,
            idx,
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: xywh.into(),
                seed,
                filled: true,
                text: Some(text.into()),
            },
            ts,
        )
        .unwrap();
    }
    page.add_surface_element(
        "surf",
        "mm-1",
        "a9",
        SurfaceElementSpec::Mindmap {
            seed: 24,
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
                    "mm-c1".into(),
                    MindmapNodeSpec {
                        index: "a1".into(),
                        parent: Some("mm-root".into()),
                        collapsed: false,
                    },
                ),
                (
                    "mm-c2".into(),
                    MindmapNodeSpec {
                        index: "a2".into(),
                        parent: Some("mm-root".into()),
                        collapsed: false,
                    },
                ),
            ],
        },
        17,
    )
    .unwrap();

    state
}

pub(super) type ToolbarView = (
    std::rc::Rc<HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
);

pub(super) fn start_edgeless_toolbar_view() -> ToolbarView {
    start_edgeless_toolbar_view_sized(1280, 800)
}

pub(super) fn start_edgeless_toolbar_view_sized(width: u32, height: u32) -> ToolbarView {
    let platform = HeadlessPlatform::new(width, height, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let doc = build_edgeless_toolbar_test_doc();
    let win = app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    let mut view = PlaygroundView::with_options(
                        PlaygroundOptions {
                            theme: PlaygroundTheme::Light,
                            mode: PlaygroundMode::Edgeless,
                            ..Default::default()
                        },
                        cx,
                    );
                    view.set_document(doc, cx);
                    view.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
                    view
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();
    (platform, app, win, hw)
}

pub(super) fn maybe_save_png(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    name: &str,
) {
    let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") else {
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
fn edgeless_element_toolbar_crdt_and_lock_align_group_ops() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();

    // 1. Shape toolbar actions: type, fill, stroke, text color, text align, stroke style/width.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetShapeType(ShapePreset::RoundedRect),
                cx,
            );
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetTextColor("--affine-palette-line-red".into()),
                cx,
            );
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetTextAlign(TextAlign::Left),
                cx,
            );
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetStrokeStyle(StrokeStyle::Dash),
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
                let (_, el) = find_surface_element(doc_snap, "shape-a").unwrap();
                let SurfaceElementKind::Shape(s) = &el.kind else {
                    panic!("expected shape");
                };
                assert!(s.radius > 0.05);
                assert_eq!(s.text_align, TextAlign::Left);
                assert_eq!(s.stroke_style, StrokeStyle::Dash);
                w.frame_snapshot().clone()
            })
        })
        .unwrap();
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar")
    );
    assert!(snap.elements.contains_key("edgeless.auto_complete.e"));
    assert!(audit_frame_snapshot(&snap).is_empty());
    maybe_save_png(&app, win, "after-shape-toolbar-light.png");

    // 2. Connector toolbar actions: mode Straight/Orthogonal, endpoints, flip direction.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["conn-1".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetConnectorMode(ConnectorMode::Orthogonal),
                cx,
            );
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetConnectorFrontEndpoint(EndpointStyle::Circle),
                cx,
            );
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetConnectorRearEndpoint(EndpointStyle::Diamond),
                cx,
            );
            v.apply_edgeless_element_action(EdgelessElementAction::FlipConnectorDirection, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let doc_snap = v.snapshot.as_ref().unwrap();
                let (_, el) = find_surface_element(doc_snap, "conn-1").unwrap();
                let SurfaceElementKind::Connector(c) = &el.kind else {
                    panic!("expected connector");
                };
                assert_eq!(c.mode, ConnectorMode::Orthogonal);
                assert_eq!(c.front_endpoint_style, EndpointStyle::Circle);
                assert_eq!(c.rear_endpoint_style, EndpointStyle::Diamond);
                assert_eq!(c.source.id.as_deref(), Some("shape-b"));
                assert_eq!(c.target.id.as_deref(), Some("shape-a"));
                w.frame_snapshot().clone()
            })
        })
        .unwrap();
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.connector_mode")
    );
    assert!(audit_frame_snapshot(&snap).is_empty());
    maybe_save_png(&app, win, "after-connector-toolbar-light.png");

    // 3. Multi-select Align & Distribute + Group / Ungroup.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into(), "shape-b".into(), "shape-c".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::Align),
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
            .contains_key("chrome.edgeless_element_toolbar.group")
    );
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.sub_menu")
    );
    assert!(audit_frame_snapshot(&snap).is_empty());
    maybe_save_png(&app, win, "after-multiselect-toolbar-light.png");

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::Align(AlignOp::Top), cx);
            v.apply_edgeless_element_action(EdgelessElementAction::Align(AlignOp::DistributeH), cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let doc_snap = v.snapshot.as_ref().unwrap();
            let y_of = |id: &str| {
                let (_, el) = find_surface_element(doc_snap, id).unwrap();
                match &el.kind {
                    SurfaceElementKind::Shape(s) => s.xywh[1],
                    _ => panic!("expected shape"),
                }
            };
            assert!((y_of("shape-a") - y_of("shape-b")).abs() < 0.5);
            assert!((y_of("shape-b") - y_of("shape-c")).abs() < 0.5);
        })
    })
    .unwrap();

    // Group -> verify Group created -> Ungroup restores children.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::Group, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let group_id = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(v.edgeless.authoring.selection.len(), 1);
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
            v.apply_edgeless_element_action(EdgelessElementAction::Ungroup, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(!v.edgeless.authoring.selection.contains(&group_id));
            assert!(v.edgeless.authoring.selection.contains("shape-a"));
        })
    })
    .unwrap();

    // 4. Lock / Unlock: locked element suppresses delete and shows Unlock pill.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                v.apply_edgeless_element_action(EdgelessElementAction::Delete, cx);
                let doc_snap = v.snapshot.as_ref().unwrap();
                assert!(find_surface_element(doc_snap, "shape-a").is_some());
                w.frame_snapshot().clone()
            })
        })
        .unwrap();
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_element_toolbar.unlock")
    );
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
        })
    })
    .unwrap();

    // 5. Frame Insert into Page -> adds `affine:surface-ref` to primary Page Note.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["frame-outer".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::InsertFrameIntoPage, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let doc_snap = v.snapshot.as_ref().unwrap();
            let note = doc_snap.block("note-main").unwrap();
            assert!(note.children.iter().any(|c| matches!(
                &c.content,
                BlockContent::SurfaceRef { reference, .. } if reference == "frame-outer"
            )));
        })
    })
    .unwrap();
}

#[test]
fn edgeless_brush_panel_quick_connect_mindmap_remote_and_note_slicer() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();

    // 1. Brush secondary panel visible when Brush tool active + color/width persisted.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_set_selection(std::iter::empty(), cx);
            v.edgeless_select_tool(EdgelessTool::Brush, w, cx);
            v.edgeless_set_brush_color(false, "--affine-palette-line-blue".into(), w, cx);
            v.edgeless_set_brush_width(false, 8.0, w, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap.elements
            .contains_key("chrome.edgeless_toolbar.brush_panel")
    );
    assert!(snap.elements.contains_key("chrome.edgeless_zoom.fit"));
    let brush_v = audit_frame_snapshot(&snap);
    assert!(
        brush_v.is_empty(),
        "brush panel audit violations: {brush_v:#?}"
    );
    maybe_save_png(&app, win, "after-brush-panel-light.png");

    // 2. Four-way auto-complete quick-connect click clones shape & attaches connector (1 undo step).
    let (new_shape, new_conn) = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                v.edgeless_select_tool(EdgelessTool::Select, w, cx);
                v.edgeless_set_selection(["shape-a".into()], cx);
                v.edgeless_quick_connect_click("shape-a", QuickConnectDirection::South, cx)
                    .expect("quick connect should create shape + connector")
            })
        })
        .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let doc_snap = v.snapshot.as_ref().unwrap();
                assert!(find_surface_element(doc_snap, &new_shape).is_some());
                let (_, conn_el) = find_surface_element(doc_snap, &new_conn).unwrap();
                let SurfaceElementKind::Connector(c) = &conn_el.kind else {
                    panic!("expected connector");
                };
                assert_eq!(c.source.id.as_deref(), Some("shape-a"));
                assert_eq!(c.target.id.as_deref(), Some(new_shape.as_str()));
                w.frame_snapshot().clone()
            })
        })
        .unwrap();
    assert!(audit_frame_snapshot(&snap).is_empty());
    maybe_save_png(&app, win, "after-quick-connect-light.png");

    // 3. Note shadow + displayMode + the turned-on note slicer splits a Note in 1 undo step.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["note-main".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetNoteShadow("--affine-note-shadow-sticker".into()),
                cx,
            );
            v.edgeless.authoring.note_slicer = Some("note-main".into());
        })
    })
    .unwrap();
    hw.request_frame();
    // Before hovering an inter-block gap, note slicer must stay hidden.
    let snap_before_hover = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        !snap_before_hover
            .elements
            .contains_key("edgeless.note_slicer"),
        "note slicer must only appear when hovering an inter-block gap"
    );

    // Move pointer over the gap between child 1 and child 2 of `note-main`.
    let gap_screen = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                let snap = v.snapshot.as_ref().unwrap();
                let item = v.edgeless.authoring.single_selected().unwrap();
                let layout = v.edgeless.cached_block_layout(&item.id, true).unwrap();
                let boundary = super::compute_note_slice_boundary(snap, item, &layout, 2).unwrap();
                let vp_origin = ui::point(ui::px(0.0), ui::px(crate::TOPBAR_HEIGHT));
                v.edgeless.camera.world_to_screen(
                    ui::point(
                        ui::px(item.rect.x + item.rect.w * 0.5),
                        ui::px(boundary.world_y),
                    ),
                    vp_origin,
                )
            })
        })
        .unwrap();
    hw.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: gap_screen,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    platform.run_until_parked();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(snap.elements.contains_key("edgeless.note_slicer"));
    assert!(audit_frame_snapshot(&snap).is_empty());
    maybe_save_png(&app, win, "after-note-slicer-light.png");

    let sliced_note = app
        .update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_slice_selected_note(2, cx)
                    .expect("note slicer should split note-main")
            })
        })
        .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let doc_snap = v.snapshot.as_ref().unwrap();
            assert_eq!(doc_snap.block("note-main").unwrap().children.len(), 2);
            assert_eq!(doc_snap.block(&sliced_note).unwrap().children.len(), 1);
            let BlockContent::Note { display_mode, .. } =
                &doc_snap.block(&sliced_note).unwrap().content
            else {
                panic!("expected note");
            };
            assert_eq!(*display_mode, NoteDisplayMode::Both);
            assert_eq!(
                super::note_shadow_type(doc_snap.block(&sliced_note).unwrap()),
                "--affine-note-shadow-sticker"
            );
        })
    })
    .unwrap();

    // 4. MindMap style/layout/collapse + Tab (add child) + Enter (add sibling) + Remote presence.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            // Inject deterministic remote peer awareness (cursor + 3px selection on shape-b).
            let mut peer = blocksuite_playground_doc::awareness::RoomAwareness::new(9001).unwrap();
            let mut payload = AwarenessPayload::new("Lin", "#7A5AF8");
            payload.set_selection(
                format!("{HOME_PAGE_ID}:peer"),
                vec![
                    serde_json::json!({ "type": "cursor", "x": 620.0, "y": 290.0 }),
                    serde_json::json!({ "type": "surface", "elements": ["shape-b"], "editing": false }),
                ],
            );
            let bytes = peer.set_local_payload(&payload, 100).unwrap();
            v.state.awareness.apply_update(&bytes, 100).unwrap();

            v.edgeless_set_selection(["mm-c1".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetMindmapStyle(MindmapStyle::Three),
                cx,
            );
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetMindmapLayout(MindmapLayoutType::Balance),
                cx,
            );
            v.apply_edgeless_element_action(EdgelessElementAction::AddMindmapChild, cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // Commit the child label, add its sibling, and commit the sibling label.
    for _ in 0..3 {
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
    }

    // Select mm-root, verify collapse works, then re-expand so both states are verified and
    // the expanded MindMap renders cleanly with no collapse stub line.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["mm-root".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleMindmapCollapse, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let doc_snap = v.snapshot.as_ref().unwrap();
            let (_, el) = find_surface_element(doc_snap, "mm-1").unwrap();
            let SurfaceElementKind::Mindmap(mm) = &el.kind else {
                panic!("expected mindmap");
            };
            assert!(mm.nodes["mm-root"].collapsed);
            // Re-expand mm-root so the rendered evidence shows the full Balance tree cleanly.
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleMindmapCollapse, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let doc_snap = v.snapshot.as_ref().unwrap();
                let (_, el) = find_surface_element(doc_snap, "mm-1").unwrap();
                let SurfaceElementKind::Mindmap(mm) = &el.kind else {
                    panic!("expected mindmap");
                };
                assert_eq!(mm.style, MindmapStyle::Three);
                assert_eq!(mm.layout_type, MindmapLayoutType::Balance);
                assert_eq!(
                    mm.nodes.len(),
                    5,
                    "expected root + 2 initial + 1 child + 1 sibling"
                );
                assert!(!mm.nodes["mm-root"].collapsed);
                w.frame_snapshot().clone()
            })
        })
        .unwrap();
    assert!(
        !snap.elements.contains_key("edgeless.auto_complete.e"),
        "MindMap nodes must suppress Shape 4-way quick-connect arrows"
    );
    assert!(snap.elements.contains_key("edgeless.remote_cursor.9001"));
    assert!(
        snap.elements
            .contains_key("edgeless.remote_selection.9001.shape-b")
    );
    mindmap_toolbar::assert_actions(&snap);
    assert!(audit_frame_snapshot(&snap).is_empty());
    maybe_save_png(&app, win, "after-mindmap-remote-light.png");
    let _ = ElementColorSlot::Text;
}

#[cfg(test)]
mod mindmap_toolbar {
    pub(super) fn assert_actions(snap: &ui::FrameSnapshot) {
        for suffix in ["mindmap_child", "mindmap_sibling", "mindmap_collapse"] {
            assert!(
                !snap
                    .elements
                    .contains_key(&format!("chrome.edgeless_element_toolbar.{suffix}"))
            );
        }
        for suffix in ["mindmap_style", "mindmap_layout"] {
            assert!(
                snap.elements
                    .contains_key(&format!("chrome.edgeless_element_toolbar.{suffix}"))
            );
        }
    }
}
