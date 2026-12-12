use super::{
    QuickConnectDirection,
    edgeless_canvas_media_tests::{frame, save_evidence},
    edgeless_toolbar_tests::start_edgeless_toolbar_view,
};
use blocksuite_playground_doc::schema::SurfaceElementSpec;
use ui::{point, px};

#[test]
fn rotated_shape_arrows_follow_each_edge_normal() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(300, |page| {
                    page.add_surface_element(
                        "surf",
                        "design",
                        "b3",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[2400,1800,240,120]".into(),
                            seed: 19,
                            filled: true,
                            text: Some("Design review".into()),
                        },
                        300,
                    )?;
                    page.set_surface_element_field(
                        "surf",
                        "design",
                        "rotate",
                        y_octo::SessionValue::Any(y_octo::Any::Integer(-35)),
                        300,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.set_edgeless_camera(2060.0, 1570.0, 1.4, cx);
            v.edgeless_set_selection(["design".to_string()], cx);
        })
    })
    .unwrap();
    platform.run_until_parked();
    let snapshot = frame(&app, win, &hw);
    save_evidence(&app, win, "rotated-shape.png");
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let (origin, _) = v.canvas_rect(w);
            let center = v
                .edgeless
                .camera
                .world_to_screen(point(px(2520.0), px(1860.0)), origin);
            let (sin, cos) = (-35.0_f32).to_radians().sin_cos();
            for (dir, x, y) in [
                (QuickConnectDirection::East, 190.0, 0.0),
                (QuickConnectDirection::West, -190.0, 0.0),
                (QuickConnectDirection::North, 0.0, -106.0),
                (QuickConnectDirection::South, 0.0, 106.0),
            ] {
                let b = snapshot.elements[dir.snapshot_id()].bounds;
                let expected = point(
                    center.x + px(x * cos - y * sin),
                    center.y + px(x * sin + y * cos),
                );
                assert!(
                    (b.x + b.width / 2.0 - f32::from(expected.x)).abs() <= 1.0,
                    "{dir:?}"
                );
                assert!(
                    (b.y + b.height / 2.0 - f32::from(expected.y)).abs() <= 1.0,
                    "{dir:?}"
                );
                assert_eq!(
                    super::hit_test_auto_complete_arrow(
                        v.edgeless.authoring.single_selected().unwrap(),
                        expected,
                        origin,
                        v.edgeless.camera
                    ),
                    Some(dir)
                );
            }
        })
    })
    .unwrap();
}

pub(super) fn pointer(
    v: &crate::PlaygroundView,
    w: &ui::Window,
    world: (f32, f32),
) -> ui::Point<ui::Pixels> {
    v.edgeless
        .camera
        .world_to_screen(point(px(world.0), px(world.1)), v.canvas_rect(w).0)
}

pub(super) fn press(position: ui::Point<ui::Pixels>, count: usize) -> ui::MouseDownEvent {
    ui::MouseDownEvent {
        button: ui::MouseButton::Left,
        position,
        modifiers: Default::default(),
        click_count: count,
        first_mouse: false,
    }
}

pub(super) fn release(position: ui::Point<ui::Pixels>) -> ui::MouseUpEvent {
    ui::MouseUpEvent {
        button: ui::MouseButton::Left,
        position,
        modifiers: Default::default(),
        click_count: 1,
    }
}

fn drag(
    v: &mut crate::PlaygroundView,
    w: &mut ui::Window,
    cx: &mut ui::Context<crate::PlaygroundView>,
    from: (f32, f32),
    to: (f32, f32),
) {
    let start = pointer(v, w, from);
    let end = pointer(v, w, to);
    v.on_edgeless_left_down(&press(start, 1), w, cx);
    v.on_edgeless_pointer_move(
        &ui::MouseMoveEvent {
            position: end,
            pressed_button: Some(ui::MouseButton::Left),
            modifiers: Default::default(),
        },
        w,
        cx,
    );
    v.on_edgeless_left_up(&release(end), w, cx);
}

#[test]
fn selected_text_click_and_enter_dispatch_follow_the_element_and_utf16_caret() {
    use super::edgeless_canvas_media_tests::keystroke;
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(300, |p| {
                    p.add_block(
                        "box",
                        BlockSpec::EdgelessText {
                            xywh: Some("[350,380,180,58]".into()),
                        },
                        Some("surf"),
                        None,
                        300,
                    )?;
                    for (id, text) in [("first", "First"), ("last", "A🌳")] {
                        p.add_block(
                            id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: text.into(),
                            },
                            Some("box"),
                            None,
                            300,
                        )?;
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    for id in ["note-main", "box"] {
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.edgeless_set_selection([], cx);
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == id)
                    .unwrap();
                let world = if id == "note-main" {
                    let layout = v.edgeless_note_layout(id).unwrap();
                    let body = layout.block("note-p1").unwrap().rect();
                    let inset = super::NOTE_CARD_PADDING;
                    (
                        item.rect.x + (inset + body.x + body.w * 0.5) * item.scale,
                        item.rect.y + (inset + body.y + body.h * 0.5) * item.scale,
                    )
                } else {
                    item.rect.center()
                };
                let position = pointer(v, w, world);
                for expected in [false, true] {
                    v.on_edgeless_left_down(&press(position, 1), w, cx);
                    v.on_edgeless_left_up(&release(position), w, cx);
                    assert_eq!(
                        v.edgeless.authoring.editing_spatial_block().is_some(),
                        expected,
                        "{id}"
                    );
                }
                v.edgeless_commit_inline_edit(w, cx);
            })
        })
        .unwrap();
    }
    for (id, edits) in [("shape-a", false), ("conn-1", true), ("box", true)] {
        app.update(|cx| win.update(cx, |v, _, cx| v.edgeless_set_selection([id.into()], cx)))
            .unwrap();
        keystroke(&app, win, &hw, &platform, "enter", Default::default());
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert_eq!(v.edgeless.authoring.inline_edit.is_some(), edits, "{id}");
                if id == "box" {
                    let caret = &v.editor.selection.as_ref().unwrap().focus;
                    assert_eq!((caret.block_id.as_str(), caret.offset()), ("last", 3));
                }
                v.edgeless_commit_inline_edit(w, cx);
            })
        })
        .unwrap();
    }
}

#[test]
fn pasted_urls_create_surface_cards_and_card_actions_follow_pointer_hits() {
    use super::edgeless_canvas_media_tests::seed_canvas_blocks;
    use crate::overlays::{ContextMenuAction, OverlayEvent};
    use ui::EntityInputHandler;
    let (_, app, win, hw) = start_edgeless_toolbar_view();
    seed_canvas_blocks(&app, win);
    for (url, target_query, params) in [
        ("https://example.org/read", None, None),
        ("https://app.affine.pro/workspace/%77/%64", Some(""), None),
        (
            "https://app.affine.pro/workspace/w/d?blockIds=b",
            Some("?blockIds=b"),
            Some(serde_json::json!({"blockIds": ["b"]})),
        ),
        (
            "https://app.affine.pro/workspace/w/d?mode=edgeless&elementIds=e",
            Some("?elementIds=e&mode=edgeless"),
            Some(serde_json::json!({"elementIds":["e"],"mode":"edgeless"})),
        ),
    ] {
        let destination = target_query
            .map(|query| format!("https://app.affine.pro/workspace/w/d{query}"))
            .unwrap_or_else(|| url.to_owned());
        hw.request_frame();
        let id = app
            .update(|cx| {
                win.update(cx, |v, w, cx| {
                    v.paste(ui::ClipboardItem::new_string(url.to_owned()), w, cx);
                    let id = v.edgeless.authoring.selection.first().unwrap().clone();
                    let snap = v.page_snapshot().unwrap();
                    let card = snap
                        .block("surf")
                        .unwrap()
                        .children
                        .iter()
                        .find(|n| n.id == id)
                        .unwrap();
                    assert_eq!(
                        card.flavour,
                        if target_query.is_some() {
                            "affine:embed-linked-doc"
                        } else {
                            "affine:bookmark"
                        }
                    );
                    if let Some(expected) = &params {
                        assert_eq!(card.props.get("prop:params"), Some(expected));
                    }
                    assert!(card.props.contains_key("prop:xywh"));
                    id
                })
            })
            .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let card = v.edgeless.authoring.single_selected().unwrap();
                assert!(!v.edgeless.authoring.can_rotate(card));
                let position = pointer(v, w, card.rect.center());
                let mut down = press(position, 1);
                down.button = ui::MouseButton::Right;
                v.edgeless_right_mouse_down(&down, w, cx);
                let copy = v
                    .overlays
                    .context_menu()
                    .unwrap()
                    .entries()
                    .into_iter()
                    .find_map(|(enabled, action)| {
                        (enabled && matches!(action, ContextMenuAction::CopyLink(_)))
                            .then_some(action)
                    })
                    .unwrap();
                v.dispatch_overlay(OverlayEvent::ContextMenuAction(copy), w, cx);
                let copied = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap();
                assert_eq!(copied, destination);
                v.on_edgeless_left_down(&press(position, 2), w, cx);
                v.on_edgeless_left_up(&release(position), w, cx);
                if params.is_some() {
                    assert_eq!(v.last_opened_link_url().unwrap(), destination);
                } else if target_query.is_some() {
                    assert_eq!(v.last_opened_embed_doc(), Some("d"));
                } else {
                    assert_eq!(v.last_opened_link_url(), Some(url));
                }
                let page = v.page_mut().unwrap();
                let commit = page.undo().unwrap().unwrap();
                v.did_edgeless_doc_commit(commit, cx);
                assert!(v.page_snapshot().unwrap().block(&id).is_none());
            })
        })
        .unwrap();
    }
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            for (id, allowed) in [
                ("shape-a", true),
                ("img-cap", true),
                ("bm-style", false),
                ("frame-outer", false),
                ("note-main", false),
            ] {
                let info = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == id)
                    .unwrap();
                assert_eq!(v.edgeless.authoring.can_rotate(info), allowed, "{id}");
            }
            for target in [(1240., 350.), (480., 185.)] {
                let pos = pointer(v, w, target);
                assert!(
                    v.edgeless_context_link_at(pos.x.into(), pos.y.into(), w)
                        .is_none()
                );
            }
            let item = v
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| i.id == "img-cap")
                .unwrap();
            let pos = pointer(v, w, item.rect.center());
            v.on_edgeless_left_down(&press(pos, 2), w, cx);
            v.on_edgeless_left_up(&release(pos), w, cx);
            assert!(v.overlays.image_lightbox().is_some());
        })
    })
    .unwrap();
}

#[test]
fn group_title_and_intersecting_empty_frame_select_without_capturing_filled_frames() {
    let (_, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            for (from, to, id, selected) in [
                ((1190., 410.), (1120., 465.), "frame-empty", true),
                ((1160., 75.), (1060., 110.), "frame-outer", false),
            ] {
                drag(v, w, cx, from, to);
                assert_eq!(
                    v.edgeless.authoring.selection.contains(id),
                    selected,
                    "{id}"
                );
            }
            v.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
            assert!(v.edgeless_group_selection(cx));
        })
    })
    .unwrap();
    hw.request_frame();
    let (id, pos) = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                let group = v.edgeless.authoring.single_selected().unwrap();
                let id = group.id.clone();
                let pos = pointer(v, w, group.title_pill_rect.unwrap().center());
                v.edgeless_set_selection([], cx);
                (id, pos)
            })
        })
        .unwrap();
    let pill_pixels = || {
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_, w, _| {
                let image = w.render_to_image().unwrap();
                image::imageops::crop_imm(
                    &image,
                    f32::from(pos.x) as u32 - 10,
                    f32::from(pos.y) as u32 - 6,
                    20,
                    12,
                )
                .to_image()
            })
        })
        .unwrap()
    };
    let idle = pill_pixels();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.on_edgeless_pointer_move(
                &ui::MouseMoveEvent {
                    position: pos,
                    pressed_button: None,
                    modifiers: Default::default(),
                },
                w,
                cx,
            );
            assert_eq!(v.edgeless.authoring.hovered_item.as_ref(), Some(&id));
        })
    })
    .unwrap();
    assert_ne!(idle, pill_pixels());
    save_evidence(&app, win, "r30-group-hover.png");
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.on_edgeless_left_down(&press(pos, 1), w, cx);
            v.on_edgeless_left_up(&release(pos), w, cx);
            assert_eq!(v.edgeless.authoring.selection.first(), Some(&id));
        })
    })
    .unwrap();
    frame(&app, win, &hw);
    save_evidence(&app, win, "r30-group-selected.png");
}

#[test]
fn detaching_a_collapsed_branch_keeps_its_hidden_descendants_and_is_undoable() {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let child = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                v.edgeless_set_selection(["mm-c1".into()], cx);
                assert!(v.edgeless_add_mindmap_node(true, cx));
                let child = v.edgeless.authoring.selection.first().unwrap().clone();
                v.edgeless_commit_inline_edit(w, cx);
                v.edgeless_set_selection(["mm-c1".into()], cx);
                child
            })
        })
        .unwrap();
    let button = |snap: &ui::FrameSnapshot| {
        let b = snap.elements["edgeless.mindmap.toggle.mm-c1"].bounds;
        point(px(b.x + b.width / 2.), px(b.y + b.height / 2.))
    };
    let positions = |v: &crate::PlaygroundView| {
        ["mm-root", "mm-c2", "mm-c1", &child].map(|id| {
            let (_, e) = super::find_surface_element(v.page_snapshot().unwrap(), id).unwrap();
            match &e.kind {
                SurfaceElementKind::Shape(s) => s.xywh,
                _ => unreachable!(),
            }
        })
    };
    let before = app
        .update(|cx| win.update(cx, |v, _, _| positions(v)))
        .unwrap();
    let toggle = button(&frame(&app, win, &hw));
    hw.simulate_click(toggle);
    platform.run_until_parked();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            assert!(
                !v.edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .any(|i| i.id == child)
            );
            let start = v
                .edgeless
                .authoring
                .single_selected()
                .unwrap()
                .rect
                .center();
            drag(v, w, cx, start, (start.0 + 395., start.1 + 105.));
            let after = positions(v);
            let snapshot = v.page_snapshot().unwrap();
            let blocksuite_playground_doc::read::BlockContent::Surface { elements, .. } =
                &snapshot.block("surf").unwrap().content
            else {
                panic!("expected surface");
            };
            let maps = elements
                .iter()
                .filter_map(|element| match &element.kind {
                    SurfaceElementKind::Mindmap(map) => Some((element.id.as_str(), map)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(maps.len(), 2);
            let (_, old) = maps.iter().find(|(id, _)| *id == "mm-1").unwrap();
            let (_, detached) = maps.iter().find(|(id, _)| *id != "mm-1").unwrap();
            assert!(old.nodes.contains_key("mm-c2"));
            assert!(!old.nodes.contains_key("mm-c1"));
            assert_eq!(detached.nodes["mm-c1"].parent, None);
            assert!(detached.nodes["mm-c1"].collapsed);
            assert_eq!(detached.nodes[&child].parent.as_deref(), Some("mm-c1"));
            let dx = after[2][0] - before[2][0];
            let dy = after[2][1] - before[2][1];
            assert!(dx > 300. && dy > 80.);
            assert_eq!(
                (after[3][0] - before[3][0], after[3][1] - before[3][1]),
                (dx, dy)
            );
            let commit = v.page_mut().unwrap().undo().unwrap().unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            assert_eq!(positions(v), before);
        })
    })
    .unwrap();
    let toggle = button(&frame(&app, win, &hw));
    hw.simulate_click(toggle);
    platform.run_until_parked();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(
                v.edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .any(|i| i.id == child)
            )
        })
    })
    .unwrap();
}

#[test]
fn deleting_across_a_text_box_and_finishing_composition_use_the_live_content_on_exit() {
    use crate::editor_session::{DocPoint, DocumentSelection};
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::EntityInputHandler;
    let (_, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(100, |page| {
                    page.add_block(
                        "text-box",
                        BlockSpec::EdgelessText {
                            xywh: Some("[900,340,200,72]".into()),
                        },
                        Some("surf"),
                        None,
                        100,
                    )?;
                    for (id, text) in [("text-a", "First"), ("text-b", "Last")] {
                        page.add_block(
                            id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: text.into(),
                            },
                            Some("text-box"),
                            None,
                            100,
                        )?;
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    for (keys, ime) in [(true, false), (false, false), (false, true)] {
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.edgeless_begin_inline_edit("text-box", w, cx));
                let before = v
                    .page_snapshot()
                    .unwrap()
                    .block("text-box")
                    .unwrap()
                    .clone();
                if keys {
                    for _ in 0..10 {
                        v.edit_key("backspace", false, w, cx).unwrap();
                    }
                } else {
                    // Delete part of the second paragraph before removing the cross-paragraph range.
                    v.replace_selection(
                        DocumentSelection {
                            anchor: DocPoint::new("text-b", 2),
                            focus: DocPoint::new("text-b", 4),
                        },
                        "",
                        w,
                        cx,
                    )
                    .unwrap();
                    v.replace_selection(
                        DocumentSelection {
                            anchor: DocPoint::new("text-a", 0),
                            focus: DocPoint::new("text-b", 2),
                        },
                        "",
                        w,
                        cx,
                    )
                    .unwrap();
                }
                let note_before = v.block_text("note-p1").unwrap().to_owned();
                let page = v.page_mut().unwrap();
                let mut peer = blocksuite_playground_doc::session::PageDocSession::new(
                    page.guid(),
                    if keys {
                        33104
                    } else if ime {
                        33106
                    } else {
                        33105
                    },
                )
                .unwrap();
                peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                    .unwrap();
                let commit = peer
                    .insert_text("note-p1", "prop:text", 0, "Peer ", 410)
                    .unwrap()
                    .unwrap();
                page.apply_remote_update_v1(&commit.update).unwrap();
                v.refresh_document();
                if ime {
                    v.replace_and_mark_text_in_range(None, "文字", None, w, cx);
                }
                v.edgeless_commit_inline_edit(w, cx);
                if ime {
                    assert_eq!(v.block_text("text-a"), Some("文字"));
                    assert!(v.page_snapshot().unwrap().block("text-box").is_some());
                } else {
                    assert!(v.page_snapshot().unwrap().block("text-box").is_none());
                    let commit = v.page_mut().unwrap().undo().unwrap().unwrap();
                    v.did_edgeless_doc_commit(commit, cx);
                    assert_eq!(v.page_snapshot().unwrap().block("text-box"), Some(&before));
                    assert_eq!(v.block_text("text-a"), Some("First"));
                    assert_eq!(v.block_text("text-b"), Some("Last"));
                    assert_eq!(
                        v.block_text("note-p1").unwrap(),
                        format!("Peer {note_before}")
                    );
                }
            })
        })
        .unwrap();
    }
}

#[test]
fn synced_docs_external_embeds_and_attachments_dispatch_their_card_actions() {
    use blocksuite_playground_doc::{read::ExternalEmbedKind, schema::BlockSpec};
    let (_, app, win, hw) = start_edgeless_toolbar_view();
    let downloads = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = downloads.clone();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.state.blobs.insert("bytes".into(), vec![1, 2, 3].into());
            v.set_on_blob_download(Some(Box::new(move |b, _, _| {
                sink.borrow_mut().push(b);
                ui::Task::ready(true)
            })));
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(200, |p| {
                    let attachment = |name: &str, mime: &str| BlockSpec::Attachment {
                        name: name.into(),
                        size: 3,
                        mime_type: mime.into(),
                        source_id: "bytes".into(),
                        caption: String::new(),
                        embed: false,
                    };
                    for (i, (id, spec)) in [
                        (
                            "attachment",
                            attachment("data.bin", "application/octet-stream"),
                        ),
                        (
                            "embed",
                            BlockSpec::ExternalEmbed {
                                kind: ExternalEmbedKind::Web,
                                url: "https://example.org/embed".into(),
                                title: None,
                                description: None,
                                html: None,
                                caption: String::new(),
                            },
                        ),
                        (
                            "synced",
                            BlockSpec::EmbedSyncedDoc {
                                page_id: "document".into(),
                                caption: String::new(),
                            },
                        ),
                        ("pdf", attachment("test.pdf", "application/pdf")),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        p.add_block(id, spec, Some("surf"), None, 200)?;
                        p.set_block_xywh(id, [1500. + i as f64 * 220., 100., 200., 120.], 200)?;
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.set_edgeless_camera(1450., -80., 1., cx);
        })
    })
    .unwrap();
    for id in ["attachment", "embed", "synced", "pdf"] {
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let info = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == id)
                    .unwrap();
                assert!(!v.edgeless.authoring.can_rotate(info));
                let pos = pointer(v, w, info.rect.center());
                assert_eq!(
                    v.edgeless_context_link_at(pos.x.into(), pos.y.into(), w)
                        .is_some(),
                    id == "embed"
                );
                v.on_edgeless_left_down(&press(pos, 2), w, cx);
                v.on_edgeless_left_up(&release(pos), w, cx);
                match id {
                    "attachment" => assert_eq!(downloads.borrow()[0].filename, "data.bin"),
                    "embed" => {
                        assert_eq!(v.last_opened_link_url(), Some("https://example.org/embed"))
                    }
                    "synced" => assert_eq!(v.last_opened_embed_doc(), Some("document")),
                    _ => assert_eq!(v.pdf_viewer().unwrap().block_id, "pdf"),
                }
            })
        })
        .unwrap();
    }
}

#[cfg(test)]
mod quick_connect_and_highlight {
    use super::*;

    #[test]
    fn rotated_quick_connect_click_binds_both_ports_and_starts_label_edit() {
        use crate::edgeless::{auto_complete_arrow_center, find_surface_element};
        use blocksuite_playground_doc::read::SurfaceElementKind;

        for dir in [
            QuickConnectDirection::East,
            QuickConnectDirection::South,
            QuickConnectDirection::West,
            QuickConnectDirection::North,
        ] {
            let (platform, app, win, hw) = start_edgeless_toolbar_view();
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let commit = v
                        .page_mut()
                        .unwrap()
                        .structural_edit(300, |page| {
                            page.add_surface_element(
                                "surf",
                                "rotated",
                                "b3",
                                SurfaceElementSpec::Shape {
                                    shape_type: "rect".into(),
                                    xywh: "[2400,1800,140,100]".into(),
                                    seed: 19,
                                    filled: true,
                                    text: Some("Source".into()),
                                },
                                300,
                            )?;
                            page.set_surface_element_field(
                                "surf",
                                "rotated",
                                "rotate",
                                y_octo::SessionValue::Any(y_octo::Any::Integer(45)),
                                300,
                            )?;
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    v.did_edgeless_doc_commit(commit, cx);
                    v.set_edgeless_camera(2070.0, 1540.0, 1.0, cx);
                })
            })
            .unwrap();
            frame(&app, win, &hw);
            let center = app
                .update(|cx| {
                    win.update(cx, |v, w, cx| {
                        let hit = pointer(v, w, (2470.0, 1850.0));
                        v.on_edgeless_pointer_move(
                            &ui::MouseMoveEvent {
                                position: hit,
                                pressed_button: None,
                                modifiers: Default::default(),
                            },
                            w,
                            cx,
                        );
                        hit
                    })
                })
                .unwrap();
            frame(&app, win, &hw);
            if dir == QuickConnectDirection::East {
                save_evidence(&app, win, "r30-rotated-hover.png");
            }
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    assert_eq!(
                        v.edgeless
                            .authoring
                            .hit_test_world(2470.0, 1850.0, 1.0)
                            .unwrap()
                            .id,
                        "rotated"
                    );
                    v.on_edgeless_pointer_move(
                        &ui::MouseMoveEvent {
                            position: point(center.x, px(-1.0)),
                            pressed_button: None,
                            modifiers: Default::default(),
                        },
                        w,
                        cx,
                    );
                    assert!(v.edgeless.authoring.hovered_item.is_none());
                    v.edgeless_set_selection(["rotated".into()], cx);
                })
            })
            .unwrap();
            frame(&app, win, &hw);
            let arrow = app
                .update(|cx| {
                    win.update(cx, |v, w, _| {
                        let (x, y) = auto_complete_arrow_center(
                            v.edgeless.authoring.single_selected().unwrap(),
                            dir,
                            v.edgeless.camera,
                            v.canvas_rect(w).0,
                        );
                        point(px(x), px(y))
                    })
                })
                .unwrap();
            hw.simulate_click(arrow);
            platform.run_until_parked();
            frame(&app, win, &hw);
            if dir == QuickConnectDirection::East {
                save_evidence(&app, win, "r30-rotated-quick-connect.png");
            }
            let (clone_id, conn_id) = app
                .update(|cx| {
                    win.update(cx, |v, _, _| {
                        let source = v
                            .edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .find(|i| i.id == "rotated")
                            .unwrap();
                        let cloned = v.edgeless.authoring.single_selected().unwrap();
                        let snapshot = v.snapshot.as_deref().unwrap();
                        let (_, clone_element) =
                            find_surface_element(snapshot, &cloned.id).unwrap();
                        let SurfaceElementKind::Shape(shape) = &clone_element.kind else {
                            panic!("Expected a shape");
                        };
                        assert_eq!(clone_element.rotate, 45.0, "{dir:?}");
                        assert!(shape.filled);
                        assert_eq!(shape.xywh[2..], [140.0, 100.0]);
                        let (sx, sy) = source.rect.center();
                        let (tx, ty) = cloned.rect.center();
                        let (dx, dy) = dir.unit_vec();
                        let (nx, ny) = crate::edgeless::rotate_point_around(dx, dy, 0.0, 0.0, 45.0);
                        let distance = if dx != 0.0 { 240.0 } else { 200.0 };
                        assert!((tx - sx - nx * distance).abs() < 0.02);
                        assert!((ty - sy - ny * distance).abs() < 0.02);

                        let connector = v
                            .edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .find_map(|item| {
                                let (_, element) = find_surface_element(snapshot, &item.id)?;
                                let SurfaceElementKind::Connector(connector) = &element.kind else {
                                    return None;
                                };
                                (connector.target.id.as_deref() == Some(cloned.id.as_str()))
                                    .then_some((item, connector))
                            })
                            .unwrap();
                        let (item, connector) = connector;
                        assert_eq!(connector.source.id.as_deref(), Some("rotated"));
                        assert_eq!(connector.source.position, Some(dir.source_port()));
                        assert_eq!(connector.target.position, Some(dir.target_port()));
                        let assert_point = |a: (f32, f32), b: (f32, f32)| {
                            assert!((a.0 - b.0).hypot(a.1 - b.1) < 0.02, "{a:?} != {b:?}");
                        };
                        assert_point(item.polyline[0], dir.source_world_anchor(source.rect, 45.0));
                        let opposite = QuickConnectDirection::ALL[(dir as usize + 2) % 4];
                        assert_point(
                            *item.polyline.last().unwrap(),
                            opposite.source_world_anchor(cloned.rect, 45.0),
                        );
                        let start = item.polyline[0];
                        for (x, y) in &item.polyline {
                            let across = (x - start.0) * ny - (y - start.1) * nx;
                            assert!(across.abs() < 0.02, "{dir:?}: {x}, {y}");
                        }
                        assert_eq!(
                            v.edgeless
                                .authoring
                                .label_editor()
                                .unwrap()
                                .target
                                .item_id(),
                            cloned.id
                        );
                        (cloned.id.clone(), item.id.clone())
                    })
                })
                .unwrap();
            use crate::edgeless::edgeless_canvas_media_tests::keystroke;
            keystroke(&app, win, &hw, &platform, "escape", Default::default());
            let command = ui::Modifiers {
                platform: true,
                control: true,
                ..Default::default()
            };
            keystroke(&app, win, &hw, &platform, "z", command);
            app.update(|cx| {
                win.update(cx, |v, _, _| {
                    let snapshot = v.snapshot.as_deref().unwrap();
                    assert!(find_surface_element(snapshot, "rotated").is_some());
                    assert!(find_surface_element(snapshot, &clone_id).is_none());
                    assert!(find_surface_element(snapshot, &conn_id).is_none());
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn shape_and_connector_highlight_swatches_write_and_clear_the_background_mark() {
        use crate::edgeless::{edgeless_canvas_media_tests::click, find_surface_element};
        use crate::overlays::{HighlightColor, marks_in_range};
        use blocksuite_playground_doc::read::SurfaceElementKind;

        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        for id in ["shape-a", "conn-1"] {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    assert!(v.edgeless_begin_inline_edit(id, w, cx));
                    v.edgeless_label_input(w, cx, |editor| editor.select(0..3));
                })
            })
            .unwrap();
            for color in [HighlightColor::Yellow, HighlightColor::Default] {
                click(&app, win, &hw, &platform, "edgeless.label_format.highlight");
                click(
                    &app,
                    win,
                    &hw,
                    &platform,
                    &format!(
                        "edgeless.label_format.highlight_menu.background.{}",
                        color.id()
                    ),
                );
                app.update(|cx| {
                    win.update(cx, |v, _, _| {
                        let snapshot = v.snapshot.as_deref().unwrap();
                        let text = match &find_surface_element(snapshot, id).unwrap().1.kind {
                            SurfaceElementKind::Shape(shape) => &shape.text,
                            SurfaceElementKind::Connector(connector) => &connector.text,
                            _ => panic!("Expected a label"),
                        };
                        assert_eq!(
                            marks_in_range(text, 0, 3).background.as_deref(),
                            color.bg_css_var()
                        );
                        assert!(marks_in_range(text, 3, 4).background.is_none());
                    })
                })
                .unwrap();
            }
        }
    }
}
