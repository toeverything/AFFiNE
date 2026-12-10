//! Canvas tool and key tests: the eraser, mind map placement, the link picker, arrow nudges and
//! mind map navigation with the camera following it, typing over a mind map node, the `[` /
//! `]` layer steps, and the `K` slicer toggle.

use blocksuite_playground_doc::read::{BlockContent, MindmapStyle, SurfaceElementKind};
use ui::{KeyDownEvent, Keystroke, Modifiers, MouseButton};

use crate::directory::EditorDocMode;

use super::{
    EdgelessElementAction, EdgelessTool, SpatialItemKind,
    edgeless_canvas_media_tests::{click, frame, keystroke},
    edgeless_toolbar_tests::{
        ToolbarView, start_edgeless_toolbar_view, start_edgeless_toolbar_view_sized,
    },
    find_surface_element,
};

fn press_key(view: &ToolbarView, key: &str, key_char: Option<&str>, shift: bool) -> bool {
    let (platform, app, win, hw) = view;
    let event = KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
            key: key.into(),
            key_char: key_char.map(Into::into),
        },
        is_held: false,
        prefer_character_input: false,
    };
    let consumed = app
        .update(|cx| win.update(cx, |v, w, cx| v.edgeless_key_down(&event, w, cx)))
        .unwrap();
    platform.run_until_parked();
    hw.request_frame();
    consumed
}

/// Screen point of a world point under the test camera.
fn screen(view: &ToolbarView, world: (f32, f32)) -> ui::Point<ui::Pixels> {
    let (_, app, win, _) = view;
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let origin = ui::point(ui::px(0.0), ui::px(crate::TOPBAR_HEIGHT));
            v.edgeless
                .camera
                .world_to_screen(ui::point(ui::px(world.0), ui::px(world.1)), origin)
        })
    })
    .unwrap()
}

/// Press at `from`, move through `path` with the button held, and release at the last point
/// unless `cancel` presses `Escape` first.
fn drag(view: &ToolbarView, from: (f32, f32), path: &[(f32, f32)], cancel: bool) {
    let (platform, app, win, hw) = view;
    let start = screen(view, from);
    let points: Vec<_> = path.iter().map(|&p| screen(view, p)).collect();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.on_edgeless_left_down(
                &ui::MouseDownEvent {
                    button: MouseButton::Left,
                    position: start,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                },
                w,
                cx,
            );
            for &position in &points {
                v.on_edgeless_pointer_move(
                    &ui::MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::default(),
                    },
                    w,
                    cx,
                );
            }
        })
    })
    .unwrap();
    if cancel {
        press_key(view, "escape", None, false);
    }
    let end = points.last().copied().unwrap_or(start);
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.on_edgeless_left_up(
                &ui::MouseUpEvent {
                    button: MouseButton::Left,
                    position: end,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                },
                w,
                cx,
            )
        })
    })
    .unwrap();
    platform.run_until_parked();
    hw.request_frame();
}

fn with_view<R>(
    view: &ToolbarView,
    f: impl FnOnce(
        &mut crate::PlaygroundView,
        &mut ui::Window,
        &mut ui::Context<crate::PlaygroundView>,
    ) -> R,
) -> R {
    let (platform, app, win, hw) = view;
    let out = app.update(|cx| win.update(cx, f)).unwrap();
    platform.run_until_parked();
    hw.request_frame();
    out
}

fn undo(view: &ToolbarView) {
    with_view(view, |v, _, cx| {
        let commit = v
            .page_mut()
            .ok()
            .and_then(|page| page.undo().ok().flatten());
        if let Some(commit) = commit {
            v.did_edgeless_doc_commit(commit, cx);
        }
    });
}

fn has_element(view: &ToolbarView, id: &str) -> bool {
    with_view(view, |v, _, _| {
        v.snapshot
            .as_deref()
            .is_some_and(|snap| find_surface_element(snap, id).is_some())
    })
}

fn xywh(view: &ToolbarView, id: &str) -> [f64; 4] {
    with_view(view, |v, _, _| {
        let snap = v.snapshot.as_deref().unwrap();
        match &find_surface_element(snap, id).unwrap().1.kind {
            SurfaceElementKind::Shape(s) => s.xywh,
            other => panic!("{id} is no shape: {other:?}"),
        }
    })
}

#[test]
fn eraser_deletes_crossed_items_in_one_undo_step_and_escape_cancels() {
    let view = start_edgeless_toolbar_view();
    assert!(press_key(&view, "e", Some("e"), false));
    assert_eq!(
        with_view(&view, |v, _, _| v.edgeless.authoring.tool),
        EdgelessTool::Eraser
    );

    // `Escape` in the middle of a drag drops it and deletes nothing.
    drag(
        &view,
        (400.0, 200.0),
        &[(430.0, 200.0), (450.0, 200.0)],
        true,
    );
    assert!(has_element(&view, "shape-a"));

    press_key(&view, "e", Some("e"), false);
    // The first step stays inside `shape-b`, so only crossing the edge of `shape-a` erases.
    drag(&view, (700.0, 220.0), &[(720.0, 222.0)], false);
    assert!(has_element(&view, "shape-b"));
    drag(
        &view,
        (400.0, 200.0),
        &[(430.0, 200.0), (450.0, 201.0)],
        false,
    );
    assert!(!has_element(&view, "shape-a"));
    assert!(has_element(&view, "shape-c"));
    undo(&view);
    assert!(has_element(&view, "shape-a"));
}

#[test]
fn mindmap_tool_places_the_chosen_style_and_link_picker_inserts_a_card() {
    let view = start_edgeless_toolbar_view();
    with_view(&view, |v, w, cx| {
        v.edgeless_select_tool(EdgelessTool::Mindmap(MindmapStyle::Two), w, cx)
    });
    let snap = with_view(&view, |_, w, _| w.frame_snapshot().clone());
    for id in [
        "mindmap_menu",
        "mindmap.style_2",
        "eraser",
        "link",
        "mindmap",
    ] {
        let key = format!("chrome.edgeless_toolbar.{id}");
        assert!(snap.elements.contains_key(&key), "missing {key}");
    }
    let before = with_view(&view, |v, _, _| v.doc_rev);
    drag(&view, (300.0, 700.0), &[], false);
    let (tool, mindmaps, selected) = with_view(&view, |v, _, _| {
        let snap = v.snapshot.as_deref().unwrap();
        let mindmaps: Vec<_> = snap
            .root
            .as_ref()
            .unwrap()
            .walk()
            .filter_map(|n| match &n.content {
                BlockContent::Surface { elements, .. } => Some(elements.clone()),
                _ => None,
            })
            .flatten()
            .filter_map(|el| match el.kind {
                SurfaceElementKind::Mindmap(mm) if mm.style == MindmapStyle::Two => Some(mm),
                _ => None,
            })
            .collect();
        (
            v.edgeless.authoring.tool,
            mindmaps,
            v.edgeless.authoring.selection.clone(),
        )
    });
    assert_eq!(tool, EdgelessTool::Select);
    assert_eq!(mindmaps.len(), 1);
    assert_eq!(mindmaps[0].nodes.len(), 4);
    assert!(selected.iter().all(|id| mindmaps[0].nodes.contains_key(id)));
    assert_eq!(with_view(&view, |v, _, _| v.doc_rev), before + 1);
    undo(&view);
    assert!(selected.iter().all(|id| !has_element(&view, id)));

    // `@` opens the picker. `Enter` inserts the first document as a vertical card.
    let target = with_view(&view, |v, _, _| {
        v.create_linked_doc("Roadmap", EditorDocMode::Page, None)
            .unwrap()
            .id
            .as_str()
            .to_owned()
    });
    with_view(&view, |v, _, cx| v.edgeless_set_selection([], cx));
    assert!(press_key(&view, "2", Some("@"), true));
    for ch in ["R", "o", "a", "d"] {
        assert!(press_key(&view, ch, Some(ch), false));
    }
    let snap = with_view(&view, |_, w, _| w.frame_snapshot().clone());
    assert!(snap.elements.contains_key("edgeless.link_picker.item.0"));
    assert!(press_key(&view, "enter", None, false));
    let card = with_view(&view, |v, _, _| {
        assert!(v.edgeless.authoring.link_picker.is_none());
        let id = v
            .edgeless
            .authoring
            .selection
            .iter()
            .next()
            .cloned()
            .unwrap();
        v.snapshot.as_deref().unwrap().block(&id).unwrap().clone()
    });
    match &card.content {
        BlockContent::EmbedLinkedDoc { page_id, .. } => assert_eq!(page_id, &target),
        other => panic!("not a linked card: {other:?}"),
    }
    assert_eq!(
        card.props
            .get("prop:xywh")
            .and_then(|v| v.as_str())
            .map(|s| s.contains("364")),
        Some(true)
    );
    undo(&view);
    assert!(with_view(&view, |v, _, _| v
        .snapshot
        .as_deref()
        .unwrap()
        .block(&card.id)
        .is_none()));
}

#[test]
fn arrows_nudge_or_walk_mind_maps_and_typing_rewrites_a_node() {
    let view = start_edgeless_toolbar_view();
    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["shape-c".into()], cx)
    });
    let start = xywh(&view, "shape-c");
    let cases: &[(&str, bool, [f64; 2])] = &[
        ("right", false, [1.0, 0.0]),
        ("down", true, [1.0, 10.0]),
        ("left", true, [-9.0, 10.0]),
        ("up", false, [-9.0, 9.0]),
    ];
    for (key, shift, [dx, dy]) in cases {
        assert!(press_key(&view, key, None, *shift));
        let now = xywh(&view, "shape-c");
        assert_eq!([now[0] - start[0], now[1] - start[1]], [*dx, *dy], "{key}");
    }
    undo(&view);
    let after_undo = xywh(&view, "shape-c");
    assert_eq!(
        [after_undo[0] - start[0], after_undo[1] - start[1]],
        [-9.0, 10.0]
    );

    // Nothing selected: arrows pass the canvas.
    with_view(&view, |v, _, cx| v.edgeless_set_selection([], cx));
    assert!(!press_key(&view, "right", None, false));

    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["mm-root".into()], cx)
    });
    for (key, expected) in [
        ("right", "mm-c1"),
        ("down", "mm-c2"),
        ("down", "mm-c2"),
        ("up", "mm-c1"),
        ("left", "mm-root"),
    ] {
        assert!(press_key(&view, key, None, false));
        let selected = with_view(&view, |v, _, _| v.edgeless.authoring.selection.clone());
        assert_eq!(
            selected.into_iter().collect::<Vec<_>>(),
            [expected],
            "{key}"
        );
    }

    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["mm-c1".into()], cx)
    });
    assert!(press_key(&view, "x", Some("x"), false));
    let editing = with_view(&view, |v, w, cx| {
        let text = v
            .edgeless
            .authoring
            .label_editor()
            .map(|ed| ed.input.text.clone());
        v.edgeless_commit_inline_edit(w, cx);
        text
    });
    assert_eq!(editing.as_deref(), Some("x"));
    let label = with_view(&view, |v, _, _| {
        match &find_surface_element(v.snapshot.as_deref().unwrap(), "mm-c1")
            .unwrap()
            .1
            .kind
        {
            SurfaceElementKind::Shape(s) => s.text.plain.clone(),
            _ => String::new(),
        }
    });
    assert_eq!(label, "x");
}

#[test]
fn shifted_characters_start_a_mind_map_label_and_one_undo_restores_it() {
    let view = start_edgeless_toolbar_view();
    let label = |view: &ToolbarView| {
        with_view(view, |v, _, _| {
            match &find_surface_element(v.snapshot.as_deref().unwrap(), "mm-c1")
                .unwrap()
                .1
                .kind
            {
                SurfaceElementKind::Shape(s) => s.text.plain.clone(),
                _ => String::new(),
            }
        })
    };
    let original = label(&view);
    for (key, typed, rest, expected) in [("r", "R", "oadmap", "Roadmap"), ("/", "?", "", "?")] {
        with_view(&view, |v, _, cx| {
            v.edgeless_set_selection(["mm-c1".into()], cx)
        });
        assert!(press_key(&view, key, Some(typed), true), "{typed}");
        with_view(&view, |v, w, cx| {
            ui::EntityInputHandler::replace_text_in_range(v, None, rest, w, cx);
            v.edgeless_commit_inline_edit(w, cx);
        });
        assert_eq!(label(&view), expected);
        undo(&view);
        assert_eq!(label(&view), original, "{typed}");
    }
}

#[test]
fn bracket_keys_step_one_layer_and_pass_through_when_nothing_moves() {
    let view = start_edgeless_toolbar_view();
    let order = |view: &ToolbarView| {
        with_view(view, |v, _, _| {
            v.edgeless
                .authoring
                .painted_items
                .iter()
                .filter(|i| !i.kind.is_block() && i.kind != SpatialItemKind::Group)
                .map(|i| i.id.clone())
                .collect::<Vec<_>>()
        })
    };
    let position = |order: &[String], id: &str| order.iter().position(|i| i == id).unwrap();
    let before = order(&view);
    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["shape-a".into()], cx)
    });
    assert!(press_key(&view, "]", Some("]"), false));
    let forward = order(&view);
    assert_eq!(
        position(&forward, "shape-a"),
        position(&before, "shape-a") + 1
    );
    assert!(press_key(&view, "[", Some("["), false));
    assert_eq!(order(&view), before);

    // No selection, a locked selection, or a modifier: the key passes through.
    assert!(!press_key(&view, "]", Some("}"), true));

    // On a mind map node a bare bracket steps the layer as `More` does, and `Shift+[` types `{`.
    let actions = [
        ("]", EdgelessElementAction::BringForward),
        ("[", EdgelessElementAction::SendBackward),
    ];
    for (key, action) in actions {
        with_view(&view, |v, _, cx| {
            v.edgeless_set_selection(["mm-c1".into()], cx)
        });
        let start = order(&view);
        assert!(press_key(&view, key, Some(key), false), "{key}");
        assert!(
            with_view(&view, |v, _, _| v
                .edgeless
                .authoring
                .label_editor()
                .is_none()),
            "{key}"
        );
        let by_key = order(&view);
        assert_ne!(by_key, start, "{key}");
        undo(&view);
        assert_eq!(order(&view), start, "{key}");
        with_view(&view, |v, _, cx| {
            v.edgeless_set_selection(["mm-c1".into()], cx);
            v.apply_edgeless_element_action(action, cx);
        });
        assert_eq!(order(&view), by_key, "{key}");
        undo(&view);
    }
    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["mm-c1".into()], cx)
    });
    assert!(press_key(&view, "[", Some("{"), true));
    let typed = with_view(&view, |v, w, cx| {
        let text = v
            .edgeless
            .authoring
            .label_editor()
            .map(|ed| ed.input.text.clone());
        v.edgeless_commit_inline_edit(w, cx);
        text
    });
    assert_eq!(typed.as_deref(), Some("{"));
    undo(&view);
    with_view(&view, |v, _, cx| v.edgeless_set_selection([], cx));
    assert!(!press_key(&view, "]", Some("]"), false));
    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["shape-a".into()], cx);
        v.edgeless_toggle_lock_selection(cx);
    });
    assert!(!press_key(&view, "[", Some("["), false));
    assert_eq!(order(&view), before);
}

#[test]
fn slicer_keys_toggle_only_for_one_unlocked_note() {
    let view = start_edgeless_toolbar_view();
    let slicer =
        |view: &ToolbarView| with_view(view, |v, _, _| v.edgeless.authoring.note_slicer.clone());
    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["note-main".into()], cx)
    });
    for (key, on) in [("k", true), ("k", false), ("-", true), ("-", false)] {
        assert!(press_key(&view, key, Some(key), false));
        assert_eq!(slicer(&view).is_some(), on, "{key}");
    }
    assert!(press_key(&view, "k", Some("k"), false));
    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["shape-a".into()], cx)
    });
    assert_eq!(
        slicer(&view),
        None,
        "another selection turns the slicer off"
    );
    assert!(!press_key(&view, "k", Some("k"), false));
    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["note-main".into()], cx);
        v.edgeless_toggle_lock_selection(cx);
    });
    assert!(!press_key(&view, "-", Some("-"), false));
    assert_eq!(slicer(&view), None);
}

#[test]
fn mind_map_arrows_pan_the_chosen_node_into_a_narrow_view() {
    let view = start_edgeless_toolbar_view_sized(360, 600);
    let visible = |view: &ToolbarView, id: &str| {
        with_view(view, |v, _, _| {
            let (vw, vh) = v.edgeless_viewport_size();
            let rect = v
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == id)
                .unwrap()
                .rect;
            let origin = ui::point(ui::px(0.0), ui::px(0.0));
            let camera = v.edgeless.camera;
            let a = camera.world_to_screen(ui::point(ui::px(rect.x), ui::px(rect.y)), origin);
            let b = camera.world_to_screen(
                ui::point(ui::px(rect.right()), ui::px(rect.bottom())),
                origin,
            );
            f32::from(a.x) >= 0.0
                && f32::from(a.y) >= 0.0
                && f32::from(b.x) <= vw
                && f32::from(b.y) <= vh
        })
    };
    with_view(&view, |v, _, cx| {
        v.edgeless_set_selection(["mm-root".into()], cx)
    });
    assert!(
        !visible(&view, "mm-c1"),
        "the first step must leave the view"
    );
    for (key, expected) in [
        ("right", "mm-c1"),
        ("down", "mm-c2"),
        ("up", "mm-c1"),
        ("left", "mm-root"),
    ] {
        assert!(press_key(&view, key, None, false), "{key}");
        view.0.advance_clock(std::time::Duration::from_millis(400));
        with_view(&view, |_, _, _| ());
        let selected = with_view(&view, |v, _, _| v.edgeless.authoring.selection.clone());
        assert_eq!(
            selected.into_iter().collect::<Vec<_>>(),
            [expected],
            "{key}"
        );
        assert!(
            visible(&view, expected),
            "{key}: {expected} stays outside the view"
        );
    }
}

#[test]
fn link_picker_scrolls_in_a_short_view_and_inserts_its_last_row() {
    let view = start_edgeless_toolbar_view_sized(320, 240);
    with_view(&view, |v, _, cx| {
        for i in 1..=8 {
            v.create_linked_doc(&format!("Zq {i}"), EditorDocMode::Page, None)
                .unwrap();
        }
        v.edgeless_set_selection([], cx);
    });
    assert!(press_key(&view, "2", Some("@"), true));
    for ch in ["Z", "q"] {
        assert!(press_key(&view, ch, Some(ch), false));
    }
    let docs = with_view(&view, |v, _, _| {
        let picker = v.edgeless.authoring.link_picker.as_ref().unwrap();
        picker
            .docs
            .iter()
            .map(|doc| doc.id.as_str().to_owned())
            .collect::<Vec<_>>()
    });
    assert_eq!(docs.len(), 8);
    let (platform, app, win, hw) = &view;
    let panel = frame(app, *win, hw).elements["edgeless.link_picker"].bounds;
    assert!(panel.y + panel.height <= 240.0, "{panel:?}");
    let wheel_at = ui::point(
        ui::px(panel.x + panel.width * 0.5),
        ui::px(panel.y + panel.height - 12.0),
    );
    hw.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: wheel_at,
        ..Default::default()
    }));
    for _ in 0..2 {
        hw.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position: wheel_at,
            delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(-102.0))),
            ..Default::default()
        }));
        frame(app, *win, hw);
    }
    let last = frame(app, *win, hw).elements["edgeless.link_picker.item.7"].bounds;
    assert!(
        last.y >= panel.y && last.y + last.height <= panel.y + panel.height,
        "{last:?} in {panel:?}"
    );
    click(app, *win, hw, platform, "edgeless.link_picker.item.7");
    let card = with_view(&view, |v, _, _| {
        assert!(v.edgeless.authoring.link_picker.is_none());
        let id = v
            .edgeless
            .authoring
            .selection
            .iter()
            .next()
            .cloned()
            .unwrap();
        v.snapshot.as_deref().unwrap().block(&id).unwrap().clone()
    });
    match &card.content {
        BlockContent::EmbedLinkedDoc { page_id, .. } => assert_eq!(page_id, &docs[7]),
        other => panic!("not a linked card: {other:?}"),
    }
    assert!(
        card.props
            .get("prop:xywh")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.contains("364") && s.contains("390"))
    );
}

#[test]
fn opening_link_picker_closes_shape_and_mindmap_tools() {
    for (tool_button, shape) in [
        ("chrome.edgeless_toolbar.shape", true),
        ("chrome.edgeless_toolbar.mindmap", false),
    ] {
        for use_hotkey in [true, false] {
            let view = start_edgeless_toolbar_view();
            let (platform, app, win, hw) = &view;
            click(app, *win, hw, platform, tool_button);
            with_view(&view, |v, _, _| {
                let authoring = &v.edgeless.authoring;
                assert_eq!(authoring.shape_picker_open, shape, "{tool_button}");
                assert!(matches!(
                    (shape, authoring.tool),
                    (true, EdgelessTool::Shape(_)) | (false, EdgelessTool::Mindmap(_))
                ));
            });

            if use_hotkey {
                assert!(press_key(&view, "2", Some("@"), true), "{tool_button}");
            } else {
                click(app, *win, hw, platform, "chrome.edgeless_toolbar.link");
            }

            with_view(&view, |v, _, _| {
                let authoring = &v.edgeless.authoring;
                assert!(authoring.link_picker.is_some(), "{tool_button}");
                assert!(!authoring.shape_picker_open, "{tool_button}");
                assert_eq!(authoring.tool, EdgelessTool::Select, "{tool_button}");
            });
        }
    }
}

#[test]
fn link_picker_edits_and_commits_platform_ime_before_inserting_one_card() {
    use ui::PlatformWindow;

    let view = start_edgeless_toolbar_view();
    let (latin, japanese) = with_view(&view, |v, w, cx| {
        let mut create = |title| {
            v.create_linked_doc(title, EditorDocMode::Page, None)
                .unwrap()
                .id
                .as_str()
                .to_owned()
        };
        let ids = (create("nihon notes"), create("日本 plan"));
        v.edgeless_set_selection([], cx);
        v.editor_focus.focus(w, cx);
        ids
    });
    let titles = |view: &ToolbarView| {
        with_view(view, |v, _, _| {
            let picker = v.edgeless.authoring.link_picker.as_ref().unwrap();
            (
                picker.query(),
                picker
                    .docs
                    .iter()
                    .map(|doc| doc.id.as_str().to_owned())
                    .collect::<Vec<_>>(),
            )
        })
    };
    let (platform, app, win, hw) = &view;
    let mut window = hw.clone();
    let mut ime = |f: &dyn Fn(&mut ui::PlatformInputHandler)| {
        let mut input = window.take_input_handler().expect("canvas input handler");
        f(&mut input);
        window.set_input_handler(input);
        platform.run_until_parked();
        hw.request_frame();
    };
    let before = with_view(&view, |v, _, _| v.doc_rev);

    assert!(press_key(&view, "2", Some("@"), true));
    ime(&|input| {
        input.replace_and_mark_text_in_range(None, "nihon", None);
        assert_eq!(input.marked_text_range(), Some(0..5));
    });
    assert_eq!(titles(&view), ("nihon".to_owned(), vec![latin.clone()]));
    // `Escape` drops the composition and keeps the picker; the next one closes it.
    assert!(press_key(&view, "escape", None, false));
    ime(&|input| assert_eq!(input.marked_text_range(), None));
    assert_eq!(titles(&view).0, "");
    assert!(press_key(&view, "escape", None, false));
    assert!(with_view(&view, |v, _, _| v
        .edgeless
        .authoring
        .link_picker
        .is_none()));

    assert!(press_key(&view, "2", Some("@"), true));
    keystroke(app, *win, hw, platform, "n", Modifiers::default());
    assert_eq!(titles(&view).0, "n");
    keystroke(app, *win, hw, platform, "backspace", Modifiers::default());
    ime(&|input| input.replace_text_in_range(None, "n"));
    assert_eq!(titles(&view).0, "n");
    keystroke(app, *win, hw, platform, "backspace", Modifiers::default());

    ime(&|input| input.replace_and_mark_text_in_range(None, "nihon", None));
    keystroke(app, *win, hw, platform, "enter", Modifiers::default());
    ime(&|input| assert_eq!(input.marked_text_range(), None));
    assert_eq!(titles(&view), ("nihon".to_owned(), vec![latin]));
    assert_eq!(with_view(&view, |v, _, _| v.doc_rev), before);

    // Replace the previous query with a new composition and commit the converted text.
    let field = frame(app, *win, hw).elements["edgeless.link_picker.query"].bounds;
    ime(&|input| {
        input.replace_and_mark_text_in_range(Some(0..5), "nihon", None);
        input.replace_text_in_range(None, "日本");
        assert_eq!(input.marked_text_range(), None);
        assert_eq!(
            input.selected_text_range(false).map(|s| s.range),
            Some(2..2)
        );
        let bounds = input.bounds_for_range(0..0).expect("field bounds");
        assert_eq!(
            (
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            ),
            (field.x, field.y, field.width, field.height)
        );
    });
    assert_eq!(titles(&view), ("日本".to_owned(), vec![japanese.clone()]));

    assert!(press_key(&view, "enter", None, false));
    let card = with_view(&view, |v, w, _| {
        assert!(v.edgeless.authoring.link_picker.is_none());
        assert!(v.editor_focus.is_focused(w));
        assert_eq!(v.edgeless.authoring.selection.len(), 1);
        let id = v
            .edgeless
            .authoring
            .selection
            .iter()
            .next()
            .cloned()
            .unwrap();
        v.snapshot.as_deref().unwrap().block(&id).unwrap().clone()
    });
    match &card.content {
        BlockContent::EmbedLinkedDoc { page_id, .. } => assert_eq!(page_id, &japanese),
        other => panic!("not a linked card: {other:?}"),
    }
    assert_eq!(with_view(&view, |v, _, _| v.doc_rev), before + 1);
}
