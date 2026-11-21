use blocksuite_playground_doc::{
    read::{PageSnapshot, RichText, SurfaceConnector, SurfaceElementKind},
    session::PageDocSession,
};
use ui::{EntityInputHandler, Modifiers, point, px, size};
use y_octo::{Any, TypePath, TypeTarget};

use super::{
    find_surface_element, frame, keystroke, start_edgeless_toolbar_view,
    start_edgeless_toolbar_view_sized,
};
use crate::overlays::marks_in_range;

fn label<'a>(snapshot: &'a PageSnapshot, id: &str) -> &'a RichText {
    match &find_surface_element(snapshot, id).unwrap().1.kind {
        SurfaceElementKind::Shape(shape) => &shape.text,
        SurfaceElementKind::Connector(connector) => &connector.text,
        _ => panic!("Expected a label"),
    }
}

fn connector<'a>(snapshot: &'a PageSnapshot, id: &str) -> &'a SurfaceConnector {
    let SurfaceElementKind::Connector(connector) =
        &find_surface_element(snapshot, id).unwrap().1.kind
    else {
        panic!("Expected a connector");
    };
    connector
}

fn modifier() -> Modifiers {
    Modifiers {
        platform: true,
        control: true,
        ..Default::default()
    }
}

#[test]
fn surface_label_toolbar_and_shortcuts_survive_v1_and_undo_one_mark_at_a_time() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();

    for id in ["shape-a", "conn-1"] {
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit(id, window, cx));
                view.edgeless_label_input(window, cx, |editor| editor.select(0..3));
            })
        })
        .unwrap();

        let click = |action: &str| {
            let snapshot = frame(&app, win, &hw);
            let bounds = snapshot.elements[&format!("edgeless.label_format.{action}")].bounds;
            hw.simulate_click(point(
                px(bounds.x + bounds.width * 0.5),
                px(bounds.y + bounds.height * 0.5),
            ));
            platform.run_until_parked();
        };
        keystroke(&app, win, &hw, &platform, "b", modifier());
        click("italic");
        click("underline");
        keystroke(
            &app,
            win,
            &hw,
            &platform,
            "s",
            Modifiers {
                shift: true,
                ..modifier()
            },
        );
        if id == "shape-a" {
            keystroke(&app, win, &hw, &platform, "k", modifier());
        } else {
            click("link");
        }
        for key in ["e", "x", "a", "m", "p", "l", "e", ".", "c", "o", "m"] {
            keystroke(&app, win, &hw, &platform, key, Modifiers::default());
        }
        click("link_apply");
        click("code");

        keystroke(&app, win, &hw, &platform, "escape", Modifiers::default());

        let bytes = app
            .update(|cx| {
                win.update(cx, |view, _, _| {
                    assert!(view.edgeless.authoring.label_editor().is_none());
                    view.page().unwrap().encode_update_v1().unwrap()
                })
            })
            .unwrap();
        let mut reopened = PageDocSession::new("cold", 307).unwrap();
        reopened.apply_remote_update_v1(&bytes).unwrap();
        let wire = reopened.export_doc_json().unwrap();
        let attrs = &wire["blocks"]["surf"]["prop:elements"]["value"][id]["text"][0]["attributes"];
        for key in ["bold", "italic", "underline", "strike", "code"] {
            assert_eq!(attrs[key], true, "{id} wire attribute {key}");
        }
        assert_eq!(attrs["link"], "https://example.com");

        let snapshot = reopened.read_page_snapshot().unwrap();
        let text = label(&snapshot, id);
        let marks = marks_in_range(text, 0, 3);
        assert!(
            marks.bold && marks.italic && marks.underline && marks.strike && marks.code,
            "{id}: {marks:?}"
        );
        assert_eq!(marks.link.as_deref(), Some("https://example.com"));
        assert!(marks_in_range(text, 3, 4).is_all_cleared());

        keystroke(&app, win, &hw, &platform, "z", modifier());
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                let text = label(view.page_snapshot().unwrap(), id);
                let marks = marks_in_range(text, 0, 3);
                assert!(!marks.code);
                assert!(marks.bold && marks.italic && marks.underline && marks.strike);
                assert_eq!(marks.link.as_deref(), Some("https://example.com"));
            })
        })
        .unwrap();
    }
}

#[test]
fn appended_typing_preserves_imported_shape_label_marks() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let local = view.page().unwrap().encode_update_v1().unwrap();
            let mut peer = PageDocSession::new("peer", 305).unwrap();
            peer.apply_remote_update_v1(&local).unwrap();
            let vector = peer.encode_state_vector_v1().unwrap();
            let y_text = TypeTarget::Path(
                TypePath::root("blocks")
                    .key("surf")
                    .key("prop:elements")
                    .key("value")
                    .key("shape-a")
                    .key("text"),
            );
            peer.inner_mut()
                .text_format(
                    &y_text,
                    0,
                    3,
                    [("bold".into(), Any::True), ("inlineCode".into(), Any::True)].into(),
                )
                .unwrap();
            let diff = peer.encode_diff_v1(&vector).unwrap();
            view.page_mut()
                .unwrap()
                .apply_remote_update_v1(&diff)
                .unwrap();
            view.snapshot = Some(std::rc::Rc::new(
                view.page().unwrap().read_page_snapshot().unwrap(),
            ));
            view.doc_rev += 1;
            cx.notify();
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
            view.replace_text_in_range(None, "!", window, cx);
            view.edgeless_commit_inline_edit(window, cx);

            let text = label(view.page_snapshot().unwrap(), "shape-a");
            assert_eq!(text.plain, "Collect!");
            let prefix = marks_in_range(text, 0, 3);
            assert!(prefix.bold && prefix.code);
            assert!(marks_in_range(text, 3, 8).is_all_cleared());
        })
    })
    .unwrap();
}

#[test]
fn mindmap_tab_and_enter_focus_new_labels_and_undo_creation_once() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    for (key, expected_parent) in [("tab", "mm-c1"), ("enter", "mm-root")] {
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.edgeless_set_selection(["mm-c1".to_string()], cx);
            })
        })
        .unwrap();
        keystroke(&app, win, &hw, &platform, key, Modifiers::default());
        let id = app
            .update(|cx| {
                win.update(cx, |view, window, _| {
                    assert!(view.editor_focus.is_focused(window));
                    let id = view.edgeless.authoring.selection.first().unwrap();
                    assert_ne!(id, "mm-c1");
                    let editor = view.edgeless.authoring.label_editor().unwrap();
                    assert_eq!(editor.target.item_id(), id);
                    let SurfaceElementKind::Mindmap(map) =
                        &find_surface_element(view.page_snapshot().unwrap(), "mm-1")
                            .unwrap()
                            .1
                            .kind
                    else {
                        panic!("Expected a mind map");
                    };
                    assert_eq!(map.nodes[id].parent.as_deref(), Some(expected_parent));
                    id.clone()
                })
            })
            .unwrap();

        keystroke(&app, win, &hw, &platform, "escape", Modifiers::default());
        keystroke(&app, win, &hw, &platform, "z", modifier());
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert!(view.edgeless.authoring.label_editor().is_none());
                assert!(find_surface_element(view.page_snapshot().unwrap(), &id).is_none());
            })
        })
        .unwrap();
    }
}

/// The root `+` button (`edgeless-auto-complete.ts` `_addMindmapNode`) and `Tab`
/// (`edgeless-keyboard.ts`) both add an edited child of the selected root. Only `Tab` moves the
/// camera to a new node outside the viewport, as `0.27.5` does.
#[test]
fn mindmap_root_plus_button_and_tab_add_an_edited_child_and_tab_centers_it() {
    for via_tab in [false, true] {
        // The root and its `+` button fit in the 700 px window, and its child column does not.
        let (platform, app, win, hw) = start_edgeless_toolbar_view_sized(700, 600);
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_edgeless_camera(0.0, 300.0, 1.0, cx);
                view.edgeless_set_selection(["mm-root".to_string()], cx);
            })
        })
        .unwrap();
        if via_tab {
            keystroke(&app, win, &hw, &platform, "tab", Modifiers::default());
        } else {
            let snap = frame(&app, win, &hw);
            let bounds = snap
                .elements
                .get("edgeless.mindmap.add_child_right")
                .unwrap_or_else(|| {
                    let keys = snap
                        .elements
                        .keys()
                        .filter(|k| k.starts_with("edgeless.mindmap"));
                    panic!("no add_child_right: {:?}", keys.collect::<Vec<_>>())
                })
                .bounds;
            hw.simulate_click(point(
                px(bounds.x + bounds.width * 0.5),
                px(bounds.y + bounds.height * 0.5),
            ));
            platform.run_until_parked();
        }
        app.update(|cx| {
            win.update(cx, |view, window, _| {
                assert!(view.editor_focus.is_focused(window), "via_tab={via_tab}");
                let id = view.edgeless.authoring.selection.first().unwrap().clone();
                let editor = view.edgeless.authoring.label_editor().unwrap();
                assert_eq!(editor.target.item_id(), id);
                let SurfaceElementKind::Mindmap(map) =
                    &find_surface_element(view.page_snapshot().unwrap(), "mm-1")
                        .unwrap()
                        .1
                        .kind
                else {
                    panic!("Expected a mind map");
                };
                assert_eq!(map.nodes[&id].parent.as_deref(), Some("mm-root"));
                let camera = view
                    .edgeless_camera_transition
                    .map_or(view.edgeless.camera, |t| t.target_camera());
                let (w, h) = view.edgeless_viewport_size();
                let shown = camera
                    .visible_world_bounds(size(px(w), px(h)))
                    .contains_rect(editor.world_rect);
                assert_eq!(shown, via_tab, "{:?}", editor.world_rect);
            })
        })
        .unwrap();
        keystroke(&app, win, &hw, &platform, "escape", Modifiers::default());
        keystroke(&app, win, &hw, &platform, "z", modifier());
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                let SurfaceElementKind::Mindmap(map) =
                    &find_surface_element(view.page_snapshot().unwrap(), "mm-1")
                        .unwrap()
                        .1
                        .kind
                else {
                    panic!("Expected a mind map");
                };
                assert_eq!(map.nodes.len(), 3, "via_tab={via_tab}");
            })
        })
        .unwrap();
    }
}

#[test]
fn clicking_a_label_with_an_open_link_field_restores_typing_and_escape() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let position = app
        .update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                view.edgeless_label_input(window, cx, |editor| editor.select(0..3));
                view.edgeless_label_layout_screen_bounds(window)
                    .unwrap()
                    .center()
            })
        })
        .unwrap();

    keystroke(&app, win, &hw, &platform, "k", modifier());
    assert!(
        frame(&app, win, &hw)
            .elements
            .contains_key("edgeless.label_format.link_input")
    );
    hw.simulate_click(position);
    platform.run_until_parked();
    assert!(
        !frame(&app, win, &hw)
            .elements
            .contains_key("edgeless.label_format.link_input")
    );
    hw.request_frame();
    let caret = app
        .update(|cx| {
            win.update(cx, |view, window, _| {
                let editor = view.edgeless.authoring.label_editor().unwrap();
                assert!(!editor.has_link_field());
                assert!(view.editor_focus.is_focused(window));
                assert!(editor.input.selection.is_empty());
                editor.input.selection.start
            })
        })
        .unwrap();

    keystroke(&app, win, &hw, &platform, "x", Modifiers::default());
    keystroke(&app, win, &hw, &platform, "escape", Modifiers::default());
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            assert!(view.edgeless.authoring.label_editor().is_none());
            let mut expected = String::from("Collect");
            expected.insert(caret, 'x');
            assert_eq!(
                label(view.page_snapshot().unwrap(), "shape-a").plain,
                expected
            );
        })
    })
    .unwrap();
}

#[test]
fn double_clicking_another_word_discards_the_link_draft() {
    use crate::rich_text::{CaretPosition, WrapAffinity};
    use blocksuite_editor::edgeless::{label_editor_text_origin, layout_label_editor_paragraph};

    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let position = app
        .update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                view.replace_text_in_range(Some(0..7), "One Two", window, cx);
                view.edgeless_label_input(window, cx, |editor| editor.select(0..3));
                let editor = view.edgeless.authoring.label_editor().unwrap();
                let bounds = view.edgeless_label_layout_screen_bounds(window).unwrap();
                let zoom = view.edgeless.camera.zoom;
                let layout = layout_label_editor_paragraph(
                    editor,
                    bounds.size.width.into(),
                    zoom,
                    view.theme,
                    window,
                )
                .unwrap();
                let (x, y) = label_editor_text_origin(
                    editor,
                    bounds.size.height.into(),
                    layout.size().height.into(),
                    zoom,
                );
                let caret = layout.caret_rect(CaretPosition {
                    utf16_offset: 5,
                    affinity: WrapAffinity::Upstream,
                });
                bounds.origin + point(px(x) + caret.origin.x, px(y) + caret.center().y)
            })
        })
        .unwrap();

    keystroke(&app, win, &hw, &platform, "k", modifier());
    for key in ["o", "l", "d", ".", "c", "o", "m"] {
        keystroke(&app, win, &hw, &platform, key, Modifiers::default());
    }
    hw.dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
        button: ui::MouseButton::Left,
        position,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    }));
    hw.dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
        button: ui::MouseButton::Left,
        position,
        modifiers: Modifiers::default(),
        click_count: 2,
    }));
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            let editor = view.edgeless.authoring.label_editor().unwrap();
            assert_eq!(editor.selected_text(), "Two");
            assert!(!editor.has_link_field());
        })
    })
    .unwrap();

    keystroke(&app, win, &hw, &platform, "k", modifier());
    keystroke(&app, win, &hw, &platform, "enter", Modifiers::default());
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            assert!(
                view.edgeless
                    .authoring
                    .label_editor()
                    .unwrap()
                    .has_link_field()
            );
            assert!(
                marks_in_range(label(view.page_snapshot().unwrap(), "shape-a"), 0, 3)
                    .link
                    .is_none()
            );
            assert!(
                marks_in_range(label(view.page_snapshot().unwrap(), "shape-a"), 4, 7)
                    .link
                    .is_none()
            );
        })
    })
    .unwrap();
}

#[test]
fn formatting_connector_whitespace_keeps_geometry_and_marks_until_close() {
    use y_octo::SessionValue;

    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let id = "conn-1";
    let offset = Any::Object(Box::new(
        [
            ("distance".into(), Any::Float64(0.25.into())),
            ("anchor".into(), Any::String("start".into())),
        ]
        .into_iter()
        .collect(),
    ));
    let xywh = [580.0, 185.0, 80.0, 26.0];
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            let page = view.page_mut().unwrap();
            page.set_surface_element_field(
                "surf",
                id,
                "labelOffset",
                SessionValue::Any(offset),
                19,
            )
            .unwrap();
            let commit = page
                .update_connector_label_geometry("surf", id, xywh, 20)
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
            assert!(view.edgeless_begin_inline_edit(id, window, cx));
            view.replace_text_in_range(Some(0..4), "  ", window, cx);
            view.edgeless_label_input(window, cx, |editor| editor.select_all());
        })
    })
    .unwrap();

    keystroke(&app, win, &hw, &platform, "b", modifier());
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            let connector = connector(view.page_snapshot().unwrap(), id);
            assert_eq!(connector.text.plain, "  ");
            assert!(marks_in_range(&connector.text, 0, 2).bold);
            assert_eq!(connector.label_xywh, Some(xywh));
            assert_eq!(connector.label_offset.distance, 0.25);
            assert_eq!(connector.label_offset.anchor, "start");
            view.edgeless_label_input(window, cx, |editor| editor.select(2..2));
        })
    })
    .unwrap();
    for key in ["o", "k"] {
        keystroke(&app, win, &hw, &platform, key, Modifiers::default());
    }
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            view.replace_text_in_range(Some(0..2), "", window, cx);
        })
    })
    .unwrap();
    keystroke(&app, win, &hw, &platform, "escape", Modifiers::default());
    let bytes = app
        .update(|cx| {
            win.update(cx, |view, _, _| {
                view.page().unwrap().encode_update_v1().unwrap()
            })
        })
        .unwrap();
    let mut reopened = PageDocSession::new("cold", 310).unwrap();
    reopened.apply_remote_update_v1(&bytes).unwrap();
    let snapshot = reopened.read_page_snapshot().unwrap();
    let connector = connector(&snapshot, id);
    assert_eq!(connector.text.plain, "ok");
    assert!(marks_in_range(&connector.text, 0, 2).bold);
    assert!(connector.label_xywh.is_some());
    assert_eq!(connector.label_offset.distance, 0.25);
    assert_eq!(connector.label_offset.anchor, "start");
}

#[test]
fn legacy_label_format_binds_selection_across_peer_prepend_and_v1_reopen() {
    use y_octo::{SessionReadValue, SessionValue};

    for id in ["shape-a", "conn-1"] {
        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .set_surface_element_field(
                        "surf",
                        id,
                        "text",
                        SessionValue::Any(Any::String("A🦀BetaZ".into())),
                        20,
                    )
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
                assert!(view.edgeless_begin_inline_edit(id, window, cx));
                view.edgeless_label_input(window, cx, |editor| editor.select(3..7));
                let editor = view.edgeless.authoring.label_editor().unwrap();
                assert_eq!(editor.selected_text(), "Beta");
                assert!(editor.anchors.is_none());
            })
        })
        .unwrap();

        keystroke(&app, win, &hw, &platform, "b", modifier());
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let local = view.page_mut().unwrap();
                let mut peer = PageDocSession::new("peer", 308).unwrap();
                peer.apply_remote_update_v1(&local.encode_update_v1().unwrap())
                    .unwrap();
                let target = TypeTarget::Path(
                    TypePath::root("blocks")
                        .key("surf")
                        .key("prop:elements")
                        .key("value")
                        .key(id),
                );
                assert!(matches!(
                    peer.inner_mut().get_map_value(&target, "text").unwrap(),
                    Some(SessionReadValue::Text(_))
                ));
                let commit = peer
                    .splice_surface_element_text("surf", id, "text", 0, 0, "PEER ", 21)
                    .unwrap()
                    .unwrap();
                local.apply_remote_update_v1(&commit.update).unwrap();
                view.snapshot = Some(std::rc::Rc::new(local.read_page_snapshot().unwrap()));
                view.doc_rev += 1;
                view.edgeless_refresh_label_editor_from_snapshot(None);
                let editor = view.edgeless.authoring.label_editor().unwrap();
                assert_eq!(editor.input.selection, 8..12, "{id}");
                assert_eq!(editor.selected_text(), "Beta", "{id}");
                cx.notify();
            })
        })
        .unwrap();
        keystroke(&app, win, &hw, &platform, "i", modifier());
        keystroke(&app, win, &hw, &platform, "escape", Modifiers::default());
        let bytes = app
            .update(|cx| {
                win.update(cx, |view, _, _| {
                    view.page().unwrap().encode_update_v1().unwrap()
                })
            })
            .unwrap();
        let mut reopened = PageDocSession::new("cold", 309).unwrap();
        reopened.apply_remote_update_v1(&bytes).unwrap();
        let snapshot = reopened.read_page_snapshot().unwrap();
        let text = label(&snapshot, id);
        assert_eq!(text.plain, "PEER A🦀BetaZ", "{id}");
        let marks = marks_in_range(text, 8, 12);
        assert!(marks.bold && marks.italic, "{id}: {marks:?}");
        for unmarked in [0..8, 12..13] {
            assert!(
                marks_in_range(text, unmarked.start, unmarked.end).is_all_cleared(),
                "{id}"
            );
        }
    }
}

#[test]
fn double_click_on_canvas_linked_card_routes_to_self_hosted_block() {
    use blocksuite_playground_doc::read::BlockContent;
    use std::{cell::RefCell, rc::Rc};
    use ui::{
        ClipboardItem, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
    };

    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let origin = "https://team.example:8443";
    let opened = Rc::new(RefCell::new(Vec::new()));
    let (item_id, target, url) = app
        .update(|cx| {
            win.update(cx, |view, window, cx| {
                view.set_block_link_origin(Some(origin));
                let opened = opened.clone();
                view.set_block_link_handler(move |target, url, _| {
                    opened.borrow_mut().push((target, url.to_owned()));
                });
                let target = crate::BlockLink {
                    origin: origin.into(),
                    workspace_id: view.state.workspace.room().into(),
                    doc_id: "destination".into(),
                    block_id: "heading".into(),
                };
                let url = crate::BlockLink::url(
                    origin,
                    &target.workspace_id,
                    &target.doc_id,
                    &target.block_id,
                );
                view.paste(ClipboardItem::new_string(url.clone()), window, cx);
                let id = view.edgeless.authoring.selection.iter().next().unwrap();
                assert!(matches!(
                    &view.page_snapshot().unwrap().block(id).unwrap().content,
                    BlockContent::EmbedLinkedDoc { page_id, .. } if page_id == &target.doc_id
                ));
                (id.to_string(), target, url)
            })
        })
        .unwrap();

    hw.request_frame();
    let position = app
        .update(|cx| {
            win.update(cx, |view, window, _| {
                let card = view
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == item_id)
                    .unwrap();
                let (x, y) = card.rect.center();
                let (origin, _) = view.canvas_rect(window);
                view.edgeless
                    .camera
                    .world_to_screen(point(px(x), px(y)), origin)
            })
        })
        .unwrap();
    let modifiers = Modifiers::default();
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers,
    }));
    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers,
        click_count: 2,
        first_mouse: false,
    }));
    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers,
        click_count: 2,
    }));
    platform.run_until_parked();
    assert_eq!(*opened.borrow(), [(target, url)]);
}

#[test]
fn rotated_shape_auto_height_keeps_world_top_center() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let read = |snapshot: &PageSnapshot| {
        let (_, element) = find_surface_element(snapshot, "shape-a").unwrap();
        let SurfaceElementKind::Shape(shape) = &element.kind else {
            panic!("Expected a shape");
        };
        shape.xywh
    };
    let top_center = |[x, y, w, h]: [f64; 4]| {
        let (sin, cos) = 45.0_f64.to_radians().sin_cos();
        (x + w * 0.5 + sin * h * 0.5, y + (1.0 - cos) * h * 0.5)
    };
    let before = app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let commit = view
                .page_mut()
                .unwrap()
                .set_surface_element_field(
                    "surf",
                    "shape-a",
                    "rotate",
                    y_octo::SessionValue::Any(Any::Integer(45)),
                    100,
                )
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
            read(view.page_snapshot().unwrap())
        })
        .unwrap()
    });
    hw.request_frame();
    let after = app.update(|cx| {
        win.update(cx, |view, window, cx| {
            assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
            view.replace_text_in_range(None, "\nOne\nTwo\nThree\nFour\nFive\nSix", window, cx);
            view.edgeless_commit_inline_edit(window, cx);
            read(view.page_snapshot().unwrap())
        })
        .unwrap()
    });
    if let Some(path) = std::env::var_os("TAIL_SHAPE_PNG") {
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                window.render_to_image().unwrap().save(path).unwrap();
            })
            .unwrap()
        });
    }
    assert!(after[3] > before[3]);
    assert_eq!(after[2], before[2]);
    let (before_x, before_y) = top_center(before);
    let (after_x, after_y) = top_center(after);
    assert!((before_x - after_x).abs() < 0.02, "{before:?} {after:?}");
    assert!((before_y - after_y).abs() < 0.02, "{before:?} {after:?}");
}

#[cfg(test)]
mod remote_locks {
    use blocksuite_playground_doc::{DocResult, schema::SurfaceElementSpec};

    use super::*;

    fn add_label_groups(page: &mut PageDocSession, child: &str) -> DocResult {
        for (group, index, member) in [("inner", "b0", child), ("outer", "b1", "inner")] {
            page.add_surface_element(
                "surf",
                group,
                index,
                SurfaceElementSpec::Group {
                    seed: 1,
                    title: group.into(),
                    children: vec![member.into()],
                },
                100,
            )?;
        }
        Ok(())
    }

    #[test]
    fn remote_outer_group_lock_closes_mindmap_label_on_typing_highlight_or_ime_commit() {
        use y_octo::SessionValue;

        use crate::overlays::{FormatAction, HighlightColor};

        #[derive(Debug)]
        enum Action {
            Type,
            OpenHighlight,
            ApplyHighlight,
            Commit,
        }

        let id = "mm-root";
        for action in [
            Action::Type,
            Action::OpenHighlight,
            Action::ApplyHighlight,
            Action::Commit,
        ] {
            let (_, app, win, hw) = start_edgeless_toolbar_view();
            let mut peer = PageDocSession::new("peer", 311).unwrap();
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let seed = view.page().unwrap().encode_update_v1().unwrap();
                    peer.apply_remote_update_v1(&seed).unwrap();
                    let groups = peer
                        .structural_edit(100, |page| {
                            add_label_groups(page, "mm-1")?;
                            if matches!(action, Action::ApplyHighlight) {
                                page.add_surface_element(
                                    "surf",
                                    "direct",
                                    "b2",
                                    SurfaceElementSpec::Group {
                                        seed: 1,
                                        title: "Direct".into(),
                                        children: vec![id.into()],
                                    },
                                    100,
                                )?;
                            }
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    sync_label_snapshot(view, &groups.update);
                    cx.notify();
                })
            })
            .unwrap();
            frame(&app, win, &hw);

            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let initial = label(&peer.read_page_snapshot().unwrap(), id).clone();
                    assert_eq!(initial.plain, "Mind Root");
                    assert!(view.edgeless_begin_inline_edit(id, window, cx));
                    view.edgeless_label_input(window, cx, |editor| editor.select(0..3));
                    match action {
                        Action::ApplyHighlight => {
                            assert!(view.edgeless_format_label(
                                FormatAction::Highlight,
                                window,
                                cx
                            ));
                        }
                        Action::Commit => {
                            view.replace_and_mark_text_in_range(
                                None,
                                "draft",
                                Some(0..5),
                                window,
                                cx,
                            );
                            assert!(view.edgeless.authoring.label_editor().unwrap().composing());
                        }
                        _ => {}
                    }

                    let lock = peer
                        .set_surface_element_field(
                            "surf",
                            "outer",
                            "lockedBySelf",
                            SessionValue::Any(Any::True),
                            200,
                        )
                        .unwrap()
                        .unwrap();
                    sync_label_snapshot(view, &lock.update);
                    assert!(view.edgeless.authoring.label_editor().is_some());
                    let before = view.page().unwrap().encode_update_v1().unwrap();

                    match action {
                        Action::Type => view.replace_text_in_range(None, "blocked", window, cx),
                        Action::OpenHighlight => {
                            assert!(!view.edgeless_format_label(
                                FormatAction::Highlight,
                                window,
                                cx
                            ));
                        }
                        Action::ApplyHighlight => {
                            view.edgeless_set_label_highlight(HighlightColor::Red, window, cx);
                        }
                        Action::Commit => view.edgeless_commit_inline_edit(window, cx),
                    }
                    assert!(
                        view.edgeless.authoring.label_editor().is_none(),
                        "{action:?}"
                    );
                    let after = view.page().unwrap().encode_update_v1().unwrap();
                    assert_eq!(after, before);
                    peer.apply_remote_update_v1(&after).unwrap();
                    assert_eq!(label(&peer.read_page_snapshot().unwrap(), id), &initial);
                })
            })
            .unwrap();
        }
    }

    fn sync_label_snapshot(view: &mut crate::PlaygroundView, update: &[u8]) {
        let local = view.page_mut().unwrap();
        local.apply_remote_update_v1(update).unwrap();
        view.snapshot = Some(std::rc::Rc::new(local.read_page_snapshot().unwrap()));
        view.doc_rev += 1;
        view.edgeless_refresh_label_editor_from_snapshot(None);
    }

    #[test]
    fn remote_label_locks_reject_format_typing_and_preedit_commit() {
        use y_octo::SessionValue;

        use crate::overlays::{FormatAction, HighlightColor};

        for (id, lock_id, action) in [
            ("shape-a", "shape-a", "open highlight"),
            ("shape-a", "shape-a", "highlight"),
            ("shape-a", "outer", "highlight"),
            ("shape-a", "outer", "type"),
            ("conn-1", "outer", "commit"),
        ] {
            let (_, app, win, hw) = start_edgeless_toolbar_view();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let initial = label(view.page_snapshot().unwrap(), id).clone();
                    assert!(view.edgeless_begin_inline_edit(id, window, cx));
                    view.edgeless_label_input(window, cx, |editor| editor.select(0..3));
                    if action == "highlight" {
                        assert!(view.edgeless_format_label(FormatAction::Highlight, window, cx));
                    } else if action == "commit" {
                        view.replace_and_mark_text_in_range(None, "draft", Some(0..5), window, cx);
                        assert!(view.edgeless.authoring.label_editor().unwrap().composing());
                    }

                    let mut peer = PageDocSession::new("peer", 310).unwrap();
                    let local_update = view.page().unwrap().encode_update_v1().unwrap();
                    peer.apply_remote_update_v1(&local_update).unwrap();
                    let lock = peer
                        .structural_edit(100, |page| {
                            if lock_id == "outer" {
                                add_label_groups(page, id)?;
                            }
                            page.set_surface_element_field(
                                "surf",
                                lock_id,
                                "lockedBySelf",
                                SessionValue::Any(Any::True),
                                100,
                            )?;
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    sync_label_snapshot(view, &lock.update);
                    assert!(view.edgeless.authoring.label_editor().is_some());
                    assert!(
                        view.edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .any(|item| item.id == id && !item.locked)
                    );
                    let before = view.page().unwrap().encode_update_v1().unwrap();
                    let could_undo = view.page().unwrap().can_undo();
                    match action {
                        "open highlight" => {
                            assert!(!view.edgeless_format_label(
                                FormatAction::Highlight,
                                window,
                                cx
                            ));
                        }
                        "highlight" => {
                            view.edgeless_set_label_highlight(HighlightColor::Red, window, cx)
                        }
                        "type" => view.replace_text_in_range(None, "blocked", window, cx),
                        "commit" => view.edgeless_commit_inline_edit(window, cx),
                        _ => unreachable!(),
                    }
                    assert!(
                        view.edgeless.authoring.label_editor().is_none(),
                        "{id} {action}"
                    );
                    assert_eq!(view.page().unwrap().encode_update_v1().unwrap(), before);
                    assert_eq!(view.page().unwrap().can_undo(), could_undo);
                    assert_eq!(label(view.page_snapshot().unwrap(), id), &initial);

                    let unlock = peer
                        .set_surface_element_field(
                            "surf",
                            lock_id,
                            "lockedBySelf",
                            SessionValue::Any(Any::False),
                            200,
                        )
                        .unwrap()
                        .unwrap();
                    sync_label_snapshot(view, &unlock.update);
                })
            })
            .unwrap();

            frame(&app, win, &hw);
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let original = label(view.page_snapshot().unwrap(), id).clone();
                    assert!(view.edgeless_begin_inline_edit(id, window, cx));
                    view.replace_text_in_range(None, "!", window, cx);
                    view.edgeless_commit_inline_edit(window, cx);
                    assert!(
                        label(view.page_snapshot().unwrap(), id)
                            .plain
                            .ends_with('!')
                    );
                    let undo = view.page_mut().unwrap().undo().unwrap().unwrap();
                    view.did_edgeless_doc_commit(undo, cx);
                    assert_eq!(label(view.page_snapshot().unwrap(), id), &original);
                })
            })
            .unwrap();
        }
    }
}
