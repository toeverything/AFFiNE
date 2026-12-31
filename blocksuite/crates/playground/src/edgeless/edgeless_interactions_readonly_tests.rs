//! Focused regression tests for W23-J1 Edgeless interactions and readonly/locked parity:
//! marquee locked/group folding, readonly/locked non-write toolbar actions, readonly shortcuts
//! (`V`/`H`/`Cmd+A`/`Cmd+C`/zoom/fit/`Escape`), `Mod+D` duplicate, macOS `Control+D` delete,
//! `Shift+S` ShapeTool guard, write gesture pointer-up readonly guards, `Wrap in Frame`
//! same-level / all-locked / `fitToViewport`, and attachment toolbar readonly copy actions.

use std::collections::BTreeSet;

use blocksuite_editor::edgeless::{
    DragItemInitial, EdgelessElementToolbarHost, EdgelessGesture, EdgelessTool, ShapePreset,
    SpatialItemKind, WorldRect, summarize_element_toolbar,
};
use blocksuite_playground_doc::schema::{BlockSpec, SurfaceElementSpec};
use ui::{
    KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseMoveEvent, MouseUpEvent, point, px,
};
use y_octo::{Any, SessionValue};

use crate::{
    DocPanelTab, HOME_PAGE_ID, PlaygroundMode,
    edgeless::{
        EdgelessElementAction,
        canvas_interaction_tests::pointer,
        frame_title_zorder_tests::{empty_edgeless_doc, start_edgeless},
        group_ops::add_surface_group,
    },
    overlays::{AttachmentToolbarAction, OverlayEvent},
};

fn key_event(key: &str, modifiers: Modifiers) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke {
            modifiers,
            key: key.into(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

fn mouse_up(pos: ui::Point<ui::Pixels>) -> MouseUpEvent {
    MouseUpEvent {
        position: pos,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 1,
    }
}

#[test]
fn marquee_filters_locked_and_folds_group_members_to_top_unlocked_group() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_surface_element(
        "surf",
        "s-free",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[40,40,80,60]".into(),
            seed: 1,
            filled: true,
            text: None,
        },
        10,
    )
    .unwrap();
    page.add_surface_element(
        "surf",
        "s-locked",
        "a1",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[140,40,80,60]".into(),
            seed: 2,
            filled: true,
            text: None,
        },
        11,
    )
    .unwrap();
    page.set_surface_element_field(
        "surf",
        "s-locked",
        "lockedBySelf",
        SessionValue::Any(Any::True),
        12,
    )
    .unwrap();
    page.add_surface_element(
        "surf",
        "s-nested",
        "a2",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[240,40,80,60]".into(),
            seed: 3,
            filled: true,
            text: None,
        },
        13,
    )
    .unwrap();
    add_surface_group(
        page,
        "g-inner".into(),
        "a3",
        4,
        "Inner".into(),
        vec!["s-nested".into()],
        false,
        14,
    )
    .unwrap();
    add_surface_group(
        page,
        "g-outer".into(),
        "a4",
        5,
        "Outer".into(),
        vec!["g-inner".into()],
        false,
        15,
    )
    .unwrap();
    page.add_surface_element(
        "surf",
        "s-in-locked-group",
        "a5",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[340,40,80,60]".into(),
            seed: 6,
            filled: true,
            text: None,
        },
        16,
    )
    .unwrap();
    add_surface_group(
        page,
        "g-locked".into(),
        "a6",
        7,
        "Locked".into(),
        vec!["s-in-locked-group".into()],
        true,
        17,
    )
    .unwrap();

    let (_platform, app, win, _hw) = start_edgeless(state, 800, 520, (0.0, 0.0), 1.0);
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_set_marquee((0.0, 0.0), (10.0, 10.0), cx);
            let end = pointer(v, w, (500.0, 200.0));
            v.on_edgeless_pointer_move(
                &MouseMoveEvent {
                    position: end,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                },
                w,
                cx,
            );
            let expected: BTreeSet<String> = ["s-free".into(), "g-outer".into()].into();
            assert_eq!(v.edgeless.authoring.selection, expected);
        })
    })
    .unwrap();
}

#[test]
fn element_toolbar_allows_non_write_actions_when_readonly_or_locked() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_surface_element(
        "surf",
        "shape-1",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[40,40,120,80]".into(),
            seed: 1,
            filled: true,
            text: Some("Hello Shape".into()),
        },
        10,
    )
    .unwrap();
    page.add_block(
        "bm-1",
        BlockSpec::Bookmark {
            url: "https://affine.pro".into(),
            title: Some("AFFiNE".into()),
            description: None,
        },
        Some("root"),
        None,
        11,
    )
    .unwrap();
    page.set_block_xywh("bm-1", [220.0, 40.0, 320.0, 100.0], 12)
        .unwrap();
    page.set_block_index("bm-1", "a1", 12).unwrap();
    page.set_block_prop(
        "bm-1",
        "prop:lockedBySelf",
        SessionValue::Any(Any::True),
        13,
    )
    .unwrap();

    let (_platform, app, win, _hw) = start_edgeless(state, 800, 520, (0.0, 0.0), 1.0);
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let rev_before = v.doc_rev();

            // 1. Locked bookmark in writable mode allows non-write media actions, blocks writes.
            v.edgeless_set_selection(["bm-1".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::MediaCopyLink, cx);
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()),
                Some("https://affine.pro".into())
            );
            v.apply_edgeless_element_action(EdgelessElementAction::MediaInfo, cx);
            assert_eq!(v.doc_panel_tab, Some(DocPanelTab::Info));
            v.doc_panel_tab = None;
            v.edgeless_element_action(EdgelessElementAction::MediaRotateCw, w, cx);
            assert_eq!(v.doc_rev(), rev_before, "locked media must block rotate");

            // 2. Readonly mode allows Copy, CopyElementLink, CopyAsMarkdown, MediaCopyLink, MediaInfo.
            v.set_edgeless_readonly(true, w, cx);
            v.edgeless_set_selection(["shape-1".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::Copy, cx);
            assert!(
                cx.read_from_clipboard()
                    .and_then(|c| c.text())
                    .is_some_and(|t| t.contains("Hello Shape")),
                "Copy must work in readonly"
            );
            v.apply_edgeless_element_action(EdgelessElementAction::CopyElementLink, cx);
            assert!(
                cx.read_from_clipboard()
                    .and_then(|c| c.text())
                    .is_some_and(|t| t.contains("shape-1")),
                "CopyElementLink must work in readonly"
            );
            v.apply_edgeless_element_action(EdgelessElementAction::CopyAsMarkdown, cx);
            assert!(
                cx.read_from_clipboard()
                    .and_then(|c| c.text())
                    .is_some_and(|t| t.contains("Hello Shape")),
                "CopyAsMarkdown must work in readonly"
            );
            v.edgeless_set_selection(["bm-1".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::MediaCopyLink, cx);
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()),
                Some("https://affine.pro".into())
            );
            v.apply_edgeless_element_action(EdgelessElementAction::MediaInfo, cx);
            assert_eq!(v.doc_panel_tab, Some(DocPanelTab::Info));
            v.edgeless_element_action(EdgelessElementAction::MediaOpenLink, w, cx);

            // Write actions remain blocked in readonly.
            v.edgeless_set_selection(["shape-1".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::Delete, cx);
            v.apply_edgeless_element_action(EdgelessElementAction::Duplicate, cx);
            assert_eq!(v.doc_rev(), rev_before, "readonly must block write actions");
        })
    })
    .unwrap();
}

#[test]
fn readonly_shortcuts_tool_switching_duplicate_control_d_and_shift_s() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_surface_element(
        "surf",
        "shape-a",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[40,40,120,80]".into(),
            seed: 1,
            filled: true,
            text: Some("Alpha".into()),
        },
        10,
    )
    .unwrap();

    let (_platform, app, win, hw) = start_edgeless(state, 800, 520, (0.0, 0.0), 1.0);
    let is_mac = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                let is_mac = cx.platform_info().is_mac();
                let cmd = Modifiers {
                    platform: is_mac,
                    control: !is_mac,
                    ..Modifiers::default()
                };
                let alt = Modifiers {
                    alt: true,
                    ..Modifiers::default()
                };
                let shift = Modifiers {
                    shift: true,
                    ..Modifiers::default()
                };

                // 1. Readonly mode allows V/H, Cmd+A, Cmd+C, zoom/fit, Escape; blocks writes.
                v.set_edgeless_readonly(true, w, cx);
                let rev_ro = v.doc_rev();
                assert!(v.edgeless_key_down(&key_event("h", Modifiers::default()), w, cx));
                assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Hand);
                assert!(v.edgeless_key_down(&key_event("v", Modifiers::default()), w, cx));
                assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Select);
                assert!(!v.edgeless_key_down(&key_event("n", Modifiers::default()), w, cx));
                assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Select);

                assert!(v.edgeless_key_down(&key_event("a", cmd), w, cx));
                assert!(v.edgeless.authoring.selection.contains("shape-a"));
                assert!(v.edgeless_key_down(&key_event("c", cmd), w, cx));
                assert!(
                    cx.read_from_clipboard()
                        .and_then(|c| c.text())
                        .is_some_and(|t| t.contains("Alpha"))
                );

                let zoom0 = v.edgeless.camera.zoom;
                assert!(v.edgeless_key_down(&key_event("=", cmd), w, cx));
                assert!(v.edgeless.camera.zoom > zoom0);
                assert!(v.edgeless_key_down(&key_event("-", cmd), w, cx));
                assert!(v.edgeless_key_down(&key_event("0", alt), w, cx));
                assert!((v.edgeless.camera.zoom - 1.0).abs() < 1e-4);
                assert!(v.edgeless_key_down(&key_event("1", alt), w, cx));
                assert!(v.edgeless_key_down(&key_event("2", alt), w, cx));

                assert!(!v.edgeless_key_down(&key_event("d", cmd), w, cx));
                assert!(!v.edgeless_key_down(&key_event("delete", Modifiers::default()), w, cx));
                assert_eq!(v.doc_rev(), rev_ro);

                assert!(v.edgeless_key_down(&key_event("escape", Modifiers::default()), w, cx));
                assert!(v.edgeless.authoring.selection.is_empty());

                // 2. Writable mode: Shift+S does not switch to ShapeTool from Select; cycles when in ShapeTool.
                v.set_edgeless_readonly(false, w, cx);
                v.edgeless_select_tool(EdgelessTool::Select, w, cx);
                assert!(!v.edgeless_key_down(&key_event("s", shift), w, cx));
                assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Select);
                v.edgeless_select_tool(EdgelessTool::Shape(ShapePreset::Rect), w, cx);
                assert!(v.edgeless_key_down(&key_event("s", shift), w, cx));
                assert_eq!(
                    v.edgeless.authoring.tool,
                    EdgelessTool::Shape(ShapePreset::Rect.prev())
                );

                // 3. Mod+D duplicates selected shape.
                v.edgeless_select_tool(EdgelessTool::Select, w, cx);
                v.edgeless_set_selection(["shape-a".into()], cx);
                let rev_before_dup = v.doc_rev();
                assert!(v.edgeless_key_down(&key_event("d", cmd), w, cx));
                assert_eq!(v.doc_rev(), rev_before_dup + 1);
                let dup_id = v
                    .edgeless
                    .authoring
                    .selection
                    .iter()
                    .next()
                    .unwrap()
                    .clone();
                assert_ne!(dup_id, "shape-a");
                is_mac
            })
        })
        .unwrap();
    hw.request_frame();

    // 4. On macOS, Control+D deletes the selected duplicated shape.
    if is_mac {
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let ctrl_only = Modifiers {
                    control: true,
                    ..Modifiers::default()
                };
                let rev_before_del = v.doc_rev();
                assert!(v.edgeless_key_down(&key_event("d", ctrl_only), w, cx));
                assert_eq!(v.doc_rev(), rev_before_del + 1);
                assert!(v.edgeless.authoring.selection.is_empty());
            })
        })
        .unwrap();
    }
}

#[test]
fn on_edgeless_left_up_blocks_all_write_gestures_when_readonly() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_surface_element(
        "surf",
        "shape-a",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[40,40,120,80]".into(),
            seed: 1,
            filled: true,
            text: None,
        },
        10,
    )
    .unwrap();

    let (_platform, app, win, _hw) = start_edgeless(state, 800, 520, (0.0, 0.0), 1.0);
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_edgeless_readonly(true, w, cx);
            let rev = v.doc_rev();
            let gestures = vec![
                EdgelessGesture::CreateShape {
                    shape_type: ShapePreset::Rect,
                    start_world: (100.0, 100.0),
                    current_world: (260.0, 200.0),
                    shift: false,
                },
                EdgelessGesture::CreateFrame {
                    start_world: (100.0, 100.0),
                    current_world: (420.0, 340.0),
                },
                EdgelessGesture::CreateNote {
                    start_world: (100.0, 100.0),
                    current_world: (220.0, 180.0),
                },
                EdgelessGesture::DrawStroke {
                    highlighter: false,
                    points_world: vec![(10.0, 10.0), (80.0, 80.0)],
                },
                EdgelessGesture::RotateSelection {
                    id: "shape-a".into(),
                    surface_id: Some("surf".into()),
                    is_block: false,
                    center_world: (100.0, 80.0),
                    start_angle: 0.0,
                    initial_rotate: 0.0,
                    current_rotate: 45.0,
                },
                EdgelessGesture::Erase {
                    targets: ["shape-a".into()].into(),
                    trail_world: vec![(100.0, 80.0)],
                },
                EdgelessGesture::DragSelection {
                    start_world: (100.0, 80.0),
                    current_world: (200.0, 180.0),
                    initial: vec![DragItemInitial {
                        id: "shape-a".into(),
                        kind: SpatialItemKind::Shape,
                        surface_id: Some("surf".into()),
                        rect: WorldRect::new(40.0, 40.0, 120.0, 80.0),
                        rotate_deg: 0.0,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                },
            ];
            for gesture in gestures {
                v.edgeless.authoring.gesture = Some(gesture);
                v.on_edgeless_left_up(&mouse_up(point(px(200.0), px(180.0))), w, cx);
                assert!(v.edgeless.authoring.gesture.is_none());
                assert_eq!(v.doc_rev(), rev, "readonly must block write gesture commit");
            }
        })
    })
    .unwrap();
}

#[test]
fn wrap_in_frame_enforces_same_level_blocks_all_locked_and_fits_viewport() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_surface_element(
        "surf",
        "s-top",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[40,40,80,60]".into(),
            seed: 1,
            filled: true,
            text: None,
        },
        10,
    )
    .unwrap();
    page.add_surface_element(
        "surf",
        "s-child",
        "a1",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[160,40,80,60]".into(),
            seed: 2,
            filled: true,
            text: None,
        },
        11,
    )
    .unwrap();
    add_surface_group(
        page,
        "g-1".into(),
        "a2",
        3,
        "Group 1".into(),
        vec!["s-child".into()],
        false,
        12,
    )
    .unwrap();
    page.add_surface_element(
        "surf",
        "s-locked",
        "a3",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[300,40,80,60]".into(),
            seed: 4,
            filled: true,
            text: None,
        },
        13,
    )
    .unwrap();
    page.set_surface_element_field(
        "surf",
        "s-locked",
        "lockedBySelf",
        SessionValue::Any(Any::True),
        14,
    )
    .unwrap();
    page.add_surface_element(
        "surf",
        "s-far",
        "a4",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[1400,900,120,80]".into(),
            seed: 5,
            filled: true,
            text: None,
        },
        15,
    )
    .unwrap();

    let (_platform, app, win, _hw) = start_edgeless(state, 800, 520, (0.0, 0.0), 1.0);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let rev = v.doc_rev();

            // 1. Cross-level selection (top-level + inside group) is rejected in summary & op.
            v.edgeless_set_selection(["s-top".into(), "s-child".into()], cx);
            let sum = summarize_element_toolbar(
                v.snapshot.as_ref().unwrap(),
                &v.edgeless.authoring,
                v.theme,
                &v.theme.palette(),
                |_| false,
            )
            .unwrap();
            assert!(!sum.can_wrap_frame);
            assert!(!sum.can_frame_section);
            assert!(!v.edgeless_wrap_selection_in_frame(cx));
            assert_eq!(v.doc_rev(), rev);

            // 2. All-locked selection is rejected in summary & op (no empty Frame created).
            v.edgeless_set_selection(["s-locked".into()], cx);
            let sum = summarize_element_toolbar(
                v.snapshot.as_ref().unwrap(),
                &v.edgeless.authoring,
                v.theme,
                &v.theme.palette(),
                |_| false,
            )
            .unwrap();
            assert!(!sum.can_wrap_frame);
            assert!(!sum.can_frame_section);
            assert!(!v.edgeless_wrap_selection_in_frame(cx));
            assert_eq!(v.doc_rev(), rev);

            // 3. Wrapping an off-viewport shape triggers fitToViewport camera update/transition.
            v.edgeless.camera = blocksuite_editor::edgeless::EdgelessCamera::new(0.0, 0.0, 1.0);
            let cam_before = v.edgeless.camera;
            v.edgeless_set_selection(["s-far".into()], cx);
            assert!(v.edgeless_wrap_selection_in_frame(cx));
            assert_eq!(v.doc_rev(), rev + 1);
            let target_cam = v
                .edgeless_camera_transition
                .as_ref()
                .map_or(v.edgeless.camera, |t| t.target_camera());
            assert_ne!(
                target_cam, cam_before,
                "wrapping off-viewport item in Frame must trigger fitToViewport"
            );
        })
    })
    .unwrap();
}

#[test]
fn attachment_toolbar_allows_copy_actions_when_readonly() {
    let mut state = empty_edgeless_doc();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "note",
        BlockSpec::Note {
            xywh: Some("[0,0,800,400]".into()),
        },
        Some("root"),
        None,
        19,
    )
    .unwrap();
    page.add_block(
        "att-1",
        BlockSpec::Attachment {
            name: "spec.pdf".into(),
            size: 1024,
            mime_type: "application/pdf".into(),
            source_id: "blob-1".into(),
            embed: false,
            caption: String::new(),
        },
        Some("note"),
        None,
        20,
    )
    .unwrap();

    let (_platform, app, win, _hw) = start_edgeless(state, 800, 520, (0.0, 0.0), 1.0);
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.mode = PlaygroundMode::Page;
            v.page_readonly = true;
            let rev = v.doc_rev();

            v.dispatch_overlay(
                OverlayEvent::AttachmentToolbarAction {
                    block_id: "att-1".into(),
                    action: AttachmentToolbarAction::CopyAsMarkdown,
                },
                w,
                cx,
            );
            assert!(
                cx.read_from_clipboard()
                    .and_then(|c| c.text())
                    .is_some_and(|t| t.contains("spec.pdf")),
                "CopyAsMarkdown must work in readonly"
            );

            v.dispatch_overlay(
                OverlayEvent::AttachmentToolbarAction {
                    block_id: "att-1".into(),
                    action: AttachmentToolbarAction::CopyLinkToBlock,
                },
                w,
                cx,
            );
            assert!(
                cx.read_from_clipboard()
                    .and_then(|c| c.text())
                    .is_some_and(|t| t.contains("att-1")),
                "CopyLinkToBlock must work in readonly"
            );

            cx.write_to_clipboard(ui::ClipboardItem::new_string("sentinel".into()));
            v.dispatch_overlay(
                OverlayEvent::AttachmentToolbarAction {
                    block_id: "att-1".into(),
                    action: AttachmentToolbarAction::Copy,
                },
                w,
                cx,
            );
            let copied = cx
                .read_from_clipboard()
                .expect("Copy must populate clipboard in readonly");
            assert_ne!(
                copied.text().as_deref(),
                Some("sentinel"),
                "Copy must overwrite clipboard in readonly"
            );
            assert!(
                copied.metadata().is_some_and(|m| m.contains("spec.pdf"))
                    || copied.text().is_some_and(|t| t.contains("spec.pdf")),
                "Copy must serialize attachment block in readonly"
            );

            // Write actions remain blocked in readonly.
            v.dispatch_overlay(
                OverlayEvent::AttachmentToolbarAction {
                    block_id: "att-1".into(),
                    action: AttachmentToolbarAction::Delete,
                },
                w,
                cx,
            );
            v.dispatch_overlay(
                OverlayEvent::AttachmentToolbarAction {
                    block_id: "att-1".into(),
                    action: AttachmentToolbarAction::Duplicate,
                },
                w,
                cx,
            );
            assert_eq!(v.doc_rev(), rev, "readonly must block attachment writes");
        })
    })
    .unwrap();
}
