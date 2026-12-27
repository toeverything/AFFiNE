//! Real pointer and keyboard regressions for canvas media blocks: caption editing below the
//! block frame, card style and view switches with their standard frames, quick-connect
//! placement around strokes, and idempotent z-order at the ends of a paint stream.

use blocksuite_playground_doc::{
    read::{BlockContent, SurfaceElementKind},
    schema::{BlockSpec, SurfaceElementSpec},
};
use ui::{Keystroke, Modifiers, point, px};

use crate::PlaygroundView;

use super::{
    EdgelessElementAction, EdgelessTool, QuickConnectDirection, auto_complete_arrow_center,
    edgeless_toolbar_tests::start_edgeless_toolbar_view, find_surface_element, parse_xywh,
};

type Win = ui::WindowHandle<PlaygroundView>;

pub(super) fn frame(
    app: &ui::ApplicationHandle,
    win: Win,
    hw: &ui::HeadlessWindow,
) -> ui::FrameSnapshot {
    hw.request_frame();
    app.update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap()
}

pub(super) fn click(
    app: &ui::ApplicationHandle,
    win: Win,
    hw: &ui::HeadlessWindow,
    platform: &ui::HeadlessPlatform,
    id: &str,
) {
    let snap = frame(app, win, hw);
    let b = snap
        .elements
        .get(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .bounds;
    hw.simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
    platform.run_until_parked();
}

/// Send one key the way a keyboard does: key handlers first, then text input.
pub(super) fn keystroke(
    app: &ui::ApplicationHandle,
    win: Win,
    hw: &ui::HeadlessWindow,
    platform: &ui::HeadlessPlatform,
    key: &str,
    modifiers: Modifiers,
) {
    hw.request_frame();
    platform.run_until_parked();
    let keystroke = Keystroke {
        modifiers,
        key: key.to_string(),
        key_char: (key.chars().count() == 1 && modifiers == Modifiers::default())
            .then(|| key.to_string()),
    };
    app.update(|cx| {
        ui::AnyWindowHandle::from(win)
            .update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx))
            .unwrap()
    });
    platform.run_until_parked();
}

/// Write the current frame to `$EDGELESS_EVIDENCE_DIR/<name>` when that variable is set.
pub(super) fn save_evidence(app: &ui::ApplicationHandle, win: Win, name: &str) {
    let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let img = app
        .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
        .unwrap()
        .expect("render_to_image");
    img.save(std::path::Path::new(&dir).join(name)).unwrap();
}

pub(super) fn command() -> Modifiers {
    Modifiers {
        platform: true,
        control: true,
        ..Modifiers::default()
    }
}

pub(super) fn seed_canvas_blocks(app: &ui::ApplicationHandle, win: Win) {
    let png: Vec<u8> = {
        let mut buf = Vec::new();
        image::RgbaImage::from_fn(96, 96, |x, y| {
            image::Rgba([0x22 + (x as u8), 0x66 + (y as u8), 0xCC, 0xFF])
        })
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .unwrap();
        buf
    };
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.state.blobs.insert("img-blob".into(), png.into());
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(300, |page| {
                    page.add_block(
                        "img-cap",
                        BlockSpec::Image {
                            source_id: "img-blob".into(),
                            width: 120.0,
                            height: 120.0,
                            caption: String::new(),
                            xywh: None,
                        },
                        Some("surf"),
                        None,
                        300,
                    )?;
                    page.set_block_xywh("img-cap", [140.0, 420.0, 120.0, 120.0], 300)?;
                    page.set_block_index("img-cap", "aN", 300)?;
                    page.add_block(
                        "bm-style",
                        BlockSpec::Bookmark {
                            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                            title: Some("Demo Video".into()),
                            description: None,
                        },
                        Some("surf"),
                        None,
                        300,
                    )?;
                    page.set_block_xywh("bm-style", [640.0, 620.0, 320.0, 116.0], 300)?;
                    page.set_block_index("bm-style", "aO", 300)?;
                    page.set_block_caption("bm-style", "Talk", 300)?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
}

pub(super) fn caption_of(v: &PlaygroundView, id: &str) -> Option<String> {
    let snap = v.page_snapshot()?;
    let node = snap.block(id)?;
    blocksuite_editor::overlays::block_caption_text(&node.content).map(str::to_string)
}

fn xywh_of(v: &PlaygroundView, id: &str) -> [f32; 4] {
    let snap = v.page_snapshot().unwrap();
    let r = parse_xywh(
        snap.block(id)
            .unwrap()
            .props
            .get("prop:xywh")
            .and_then(|v| v.as_str())
            .unwrap(),
    )
    .unwrap();
    [r.x, r.y, r.w, r.h]
}

#[test]
fn canvas_image_caption_owns_keys_draws_below_frame_and_closes_cleanly() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    seed_canvas_blocks(&app, win);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["img-cap".into()], cx)
        })
    })
    .unwrap();
    click(
        &app,
        win,
        &hw,
        &platform,
        "chrome.edgeless_element_toolbar.media_caption",
    );
    let opened = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                v.active_caption_editor().map(|ed| ed.block_id.clone())
            })
        })
        .unwrap();
    assert_eq!(opened.as_deref(), Some("img-cap"));

    // Tool hotkeys (`n`, `t`) and `Backspace` edit the caption instead of the canvas.
    for key in ["n", "o", "t", "e", "backspace", "k"] {
        keystroke(&app, win, &hw, &platform, key, Modifiers::default());
    }
    let snap = frame(&app, win, &hw);
    save_evidence(&app, win, "canvas-image-caption-editing.png");
    let (tool, image_bottom, caption) = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "img-cap")
                    .expect("image stays on the canvas")
                    .clone();
                let bottom = v.edgeless.camera.world_to_screen(
                    point(px(item.rect.x), px(item.rect.bottom())),
                    point(px(0.0), px(crate::TOPBAR_HEIGHT)),
                );
                (
                    v.edgeless.authoring.tool,
                    f32::from(bottom.y),
                    caption_of(v, "img-cap"),
                )
            })
        })
        .unwrap();
    assert_eq!(tool, EdgelessTool::Select);
    assert_eq!(caption.as_deref(), Some("notk"));
    let focus = snap
        .elements
        .get("edgeless.caption_focus")
        .expect("caption slot is drawn while editing");
    assert_eq!(focus.text.as_deref(), Some("notk"));
    let caret = snap
        .elements
        .get("edgeless.caption_caret")
        .expect("caret is drawn while editing")
        .bounds;
    assert!(
        caret.y >= image_bottom && focus.bounds.y >= image_bottom,
        "caption sits below the image frame: caret {caret:?}, frame bottom {image_bottom}"
    );

    // `Enter` closes the editor; one undo restores the empty caption.
    keystroke(&app, win, &hw, &platform, "enter", Modifiers::default());
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(v.active_caption_editor().is_none());
            assert_eq!(caption_of(v, "img-cap").as_deref(), Some("notk"));
        })
    })
    .unwrap();
    keystroke(&app, win, &hw, &platform, "z", command());
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(caption_of(v, "img-cap").as_deref(), Some(""));
        })
    })
    .unwrap();

    // `Escape` commits and closes; deleting the block closes a reopened editor.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["img-cap".into()], cx)
        })
    })
    .unwrap();
    click(
        &app,
        win,
        &hw,
        &platform,
        "chrome.edgeless_element_toolbar.media_caption",
    );
    keystroke(&app, win, &hw, &platform, "x", Modifiers::default());
    keystroke(&app, win, &hw, &platform, "escape", Modifiers::default());
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            assert!(v.active_caption_editor().is_none());
            assert_eq!(caption_of(v, "img-cap").as_deref(), Some("x"));
            v.edgeless_set_selection(["img-cap".into()], cx);
        })
    })
    .unwrap();
    click(
        &app,
        win,
        &hw,
        &platform,
        "chrome.edgeless_element_toolbar.media_caption",
    );
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            assert!(v.active_caption_editor().is_some());
            let commit = v
                .page_mut()
                .unwrap()
                .delete_block_subtree("surf", "img-cap", 400)
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            assert!(
                v.active_caption_editor().is_none(),
                "a deleted block leaves no caption editor behind"
            );
        })
    })
    .unwrap();
    let snap = frame(&app, win, &hw);
    assert!(!snap.elements.contains_key("edgeless.caption_focus"));
}

#[test]
fn canvas_caption_click_places_caret_and_outside_press_closes_it() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    seed_canvas_blocks(&app, win);
    app.update(|cx| win.update(cx, |v, _, cx| v.set_edgeless_camera(300.0, 300.0, 1.0, cx)))
        .unwrap();
    let snap = frame(&app, win, &hw);
    let card = snap.elements.get("edgeless.block.bm-style").unwrap().bounds;
    // The caption `Talk` is centered just below the card frame.
    hw.simulate_click(point(
        px(card.x + card.width * 0.5),
        px(card.y + card.height + 12.0),
    ));
    platform.run_until_parked();
    keystroke(&app, win, &hw, &platform, "s", Modifiers::default());
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let ed = v.active_caption_editor().expect("press opens the caption");
            assert_eq!(ed.block_id, "bm-style");
            let caption = caption_of(v, "bm-style").unwrap();
            assert_eq!(caption.len(), 5);
            assert!(
                caption.contains('s') && caption != "Talks",
                "caret placed by the press"
            );
        })
    })
    .unwrap();
    hw.simulate_click(point(px(40.0), px(700.0)));
    platform.run_until_parked();
    app.update(|cx| win.update(cx, |v, _, _| assert!(v.active_caption_editor().is_none())))
        .unwrap();
}

#[test]
fn canvas_card_style_and_view_switches_write_standard_frames_in_one_undo_step() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    seed_canvas_blocks(&app, win);
    let zoom = 1.0;
    app.update(|cx| win.update(cx, |v, _, cx| v.set_edgeless_camera(400.0, 520.0, zoom, cx)))
        .unwrap();
    // (style, width, height) from BlockSuite `EMBED_CARD_WIDTH` / `EMBED_CARD_HEIGHT`.
    for (style, w, h) in [
        ("cube", 170.0, 114.0),
        ("list", 752.0, 46.0),
        ("vertical", 364.0, 390.0),
        ("horizontal", 752.0, 116.0),
    ] {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(["bm-style".into()], cx);
                v.apply_edgeless_element_action(
                    EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::MediaStyle),
                    cx,
                );
            })
        })
        .unwrap();
        click(
            &app,
            win,
            &hw,
            &platform,
            &format!("chrome.edgeless_element_toolbar.sub.style_{style}"),
        );
        let snap = frame(&app, win, &hw);
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(xywh_of(v, "bm-style"), [640.0, 620.0, w, h], "{style}");
                let item = v.edgeless.authoring.single_selected().unwrap();
                assert_eq!(
                    (item.rect.w, item.rect.h),
                    (w, h),
                    "selection box of {style}"
                );
            })
        })
        .unwrap();
        if style == "cube" {
            save_evidence(&app, win, "canvas-bookmark-cube-selection.png");
        }
        let card = snap.elements.get("edgeless.block.bm-style").unwrap().bounds;
        assert!(
            (card.width - w * zoom).abs() < 0.5 && (card.height - h * zoom).abs() < 0.5,
            "{style} card fills its frame: {card:?}"
        );
    }
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v.page_mut().unwrap().undo().unwrap().unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            assert_eq!(xywh_of(v, "bm-style"), [640.0, 620.0, 364.0, 390.0]);
            let snap = v.page_snapshot().unwrap();
            assert_eq!(
                snap.block("bm-style")
                    .unwrap()
                    .props
                    .get("prop:style")
                    .and_then(|s| s.as_str()),
                Some("vertical"),
                "one undo restores style and frame together"
            );
        })
    })
    .unwrap();

    // Bookmark -> YouTube embed -> bookmark, each one undo step that the selection follows.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["bm-style".into()], cx)
        })
    })
    .unwrap();
    click(
        &app,
        win,
        &hw,
        &platform,
        "chrome.edgeless_element_toolbar.media_view",
    );
    frame(&app, win, &hw);
    evidence::capture_media_toolbar(&app, win, &hw);
    click(
        &app,
        win,
        &hw,
        &platform,
        "chrome.edgeless_element_toolbar.sub.view_embed",
    );
    frame(&app, win, &hw);
    let embed_id = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                let id = v.edgeless.authoring.single_selected().unwrap().id.clone();
                let snap = v.page_snapshot().unwrap();
                let node = snap.block(&id).unwrap();
                assert!(matches!(node.content, BlockContent::ExternalEmbed { .. }));
                assert_eq!(
                    node.props.get("prop:style").and_then(|s| s.as_str()),
                    Some("video")
                );
                assert_eq!(xywh_of(v, &id), [640.0, 620.0, 752.0, 544.0]);
                assert_eq!(caption_of(v, &id).as_deref(), Some("Talk"));
                id
            })
        })
        .unwrap();
    click(
        &app,
        win,
        &hw,
        &platform,
        "chrome.edgeless_element_toolbar.media_view",
    );
    frame(&app, win, &hw);
    click(
        &app,
        win,
        &hw,
        &platform,
        "chrome.edgeless_element_toolbar.sub.view_card",
    );
    frame(&app, win, &hw);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let id = v.edgeless.authoring.single_selected().unwrap().id.clone();
            assert_ne!(id, embed_id);
            let snap = v.page_snapshot().unwrap();
            let node = snap.block(&id).unwrap();
            assert!(matches!(
                &node.content,
                BlockContent::Bookmark { url, title, .. }
                    if url.contains("youtube.com") && title.as_deref() == Some("Demo Video")
            ));
            assert_eq!(
                node.props.get("prop:style").and_then(|s| s.as_str()),
                Some("horizontal")
            );
            assert_eq!(xywh_of(v, &id), [640.0, 620.0, 752.0, 116.0]);
            assert_eq!(caption_of(v, &id).as_deref(), Some("Talk"));
            let commit = v.page_mut().unwrap().undo().unwrap().unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            let snap = v.page_snapshot().unwrap();
            assert!(snap.block(&id).is_none());
            assert!(matches!(
                snap.block(&embed_id).unwrap().content,
                BlockContent::ExternalEmbed { .. }
            ));
        })
    })
    .unwrap();
}

#[test]
fn quick_connect_south_clone_avoids_highlighter_stroke() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(300, |page| {
                    page.add_surface_element(
                        "surf",
                        "hl-south".to_string(),
                        "b1",
                        SurfaceElementSpec::Highlighter {
                            seed: 5,
                            points: vec![
                                vec![0.0, 0.0, 0.5],
                                vec![140.0, 100.0, 0.5],
                                vec![0.0, 200.0, 0.5],
                            ],
                            xywh: "[430,300,140,200]".into(),
                        },
                        300,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.edgeless_set_selection(["shape-a".into()], cx);
        })
    })
    .unwrap();
    frame(&app, win, &hw);
    let arrow = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                let single = v.edgeless.authoring.single_selected().unwrap().clone();
                auto_complete_arrow_center(
                    &single,
                    QuickConnectDirection::South,
                    v.edgeless.camera,
                    point(px(0.0), px(crate::TOPBAR_HEIGHT)),
                )
            })
        })
        .unwrap();
    hw.simulate_click(point(px(arrow.0), px(arrow.1)));
    platform.run_until_parked();
    frame(&app, win, &hw);
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            let stroke = v
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| i.id == "hl-south")
                .unwrap()
                .rect;
            let clones: Vec<_> = v
                .edgeless
                .authoring
                .painted_items
                .iter()
                .filter(|i| {
                    find_surface_element(snap, &i.id)
                        .is_some_and(|(_, el)| matches!(el.kind, SurfaceElementKind::Shape(_)))
                        && !["shape-a", "shape-b", "shape-c", "mm-root", "mm-c1", "mm-c2"]
                            .contains(&i.id.as_str())
                })
                .collect();
            assert_eq!(clones.len(), 1, "one clone from the south arrow");
            assert!(
                !clones[0].rect.intersects(stroke),
                "clone {:?} covers the stroke {stroke:?}",
                clones[0].rect
            );
        })
    })
    .unwrap();
}

#[test]
fn z_order_at_the_end_of_its_stream_writes_nothing() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(300, |page| {
                    page.add_surface_element(
                        "surf",
                        "shape-top".to_string(),
                        "b9",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[120,560,120,80]".into(),
                            seed: 31,
                            filled: true,
                            text: None,
                        },
                        300,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    // `shape-a` (`a1`) is the lowest canvas element and `shape-top` (`b9`) the highest; the
    // frame and notes below or above them belong to the block stream.
    for (id, item) in [
        ("shape-a", "send_backward"),
        ("shape-a", "send_to_back"),
        ("shape-top", "bring_forward"),
        ("shape-top", "bring_to_front"),
    ] {
        let (doc, can_undo) = app
            .update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.edgeless_set_selection([id.into()], cx);
                    let page = v.page().unwrap();
                    (page.encode_update_v1().unwrap(), page.can_undo())
                })
            })
            .unwrap();
        click(
            &app,
            win,
            &hw,
            &platform,
            "chrome.edgeless_element_toolbar.more",
        );
        click(
            &app,
            win,
            &hw,
            &platform,
            &format!("chrome.edgeless_element_toolbar.more.{item}"),
        );
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let page = v.page().unwrap();
                assert_eq!(page.encode_update_v1().unwrap(), doc, "{id} {item}");
                assert_eq!(page.can_undo(), can_undo, "{id} {item}");
            })
        })
        .unwrap();
    }
}

#[test]
fn canvas_media_download_requires_host_channel_and_cached_bytes() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let png: Vec<u8> = {
        let mut buf = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0x10, 0x80, 0xEE, 0xFF]))
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    };
    let doc_bytes = b"hello-attachment".to_vec();

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(320, |page| {
                    page.add_block(
                        "img-dl",
                        BlockSpec::Image {
                            source_id: "img-dl-blob".into(),
                            width: 140.0,
                            height: 120.0,
                            caption: "Sketch".into(),
                            xywh: None,
                        },
                        Some("surf"),
                        None,
                        320,
                    )?;
                    page.set_block_xywh("img-dl", [200.0, 260.0, 140.0, 120.0], 320)?;
                    page.set_block_index("img-dl", "b2", 320)?;
                    page.add_block(
                        "att-dl",
                        BlockSpec::Attachment {
                            name: "spec.txt".into(),
                            size: doc_bytes.len() as i64,
                            mime_type: "text/plain".into(),
                            source_id: "att-dl-blob".into(),
                            caption: String::new(),
                            embed: false,
                        },
                        Some("surf"),
                        None,
                        320,
                    )?;
                    page.set_block_xywh("att-dl", [420.0, 260.0, 260.0, 88.0], 320)?;
                    page.set_block_index("att-dl", "b3", 320)?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();

    // (block_id, source_id, payload, filename, mime_type)
    let targets = [
        ("img-dl", "img-dl-blob", &png, "Sketch.png", "image/png"),
        (
            "att-dl",
            "att-dl-blob",
            &doc_bytes,
            "spec.txt",
            "text/plain",
        ),
    ];
    // (label, has_callback, has_bytes, expect_deliver)
    let scenarios = [
        ("missing_callback", false, true, false),
        ("missing_bytes", true, false, false),
        ("channel_and_bytes", true, true, true),
    ];

    for (block_id, source_id, payload, expected_name, expected_mime) in targets {
        for (label, has_callback, has_bytes, expect_deliver) in scenarios {
            let received = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let sink = received.clone();
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.state.blobs.remove(source_id);
                    if has_bytes {
                        v.state
                            .blobs
                            .insert(source_id.into(), payload.clone().into());
                    }
                    if has_callback {
                        v.set_on_blob_download(Some(Box::new(move |blob, _, _| {
                            sink.borrow_mut().push(blob);
                            ui::Task::ready(true)
                        })));
                    } else {
                        v.set_on_blob_download(None);
                    }
                    v.edgeless_set_selection([block_id.into()], cx);
                })
            })
            .unwrap();
            let snap = frame(&app, win, &hw);
            let shown = snap
                .elements
                .contains_key("chrome.edgeless_element_toolbar.media_download");
            assert_eq!(
                shown, expect_deliver,
                "{block_id}/{label}: Download button visibility"
            );
            if expect_deliver {
                click(
                    &app,
                    win,
                    &hw,
                    &platform,
                    "chrome.edgeless_element_toolbar.media_download",
                );
                let got = received.borrow();
                assert_eq!(got.len(), 1, "{block_id}/{label}: delivered once");
                assert_eq!(got[0].source_id, source_id);
                assert_eq!(got[0].filename, expected_name);
                assert_eq!(got[0].mime_type, expected_mime);
                assert_eq!(&got[0].bytes, payload);
            } else {
                app.update(|cx| {
                    win.update(cx, |v, _, cx| {
                        v.apply_edgeless_element_action(EdgelessElementAction::MediaDownload, cx);
                    })
                })
                .unwrap();
                assert!(
                    received.borrow().is_empty(),
                    "{block_id}/{label}: hidden download must not deliver"
                );
            }
        }
    }
}

#[cfg(test)]
mod evidence {
    use super::{Win, frame};
    use crate::{PlaygroundTheme, edgeless::edgeless_toolbar_tests::maybe_save_png};

    pub(super) fn capture_media_toolbar(
        app: &ui::ApplicationHandle,
        win: Win,
        hw: &ui::HeadlessWindow,
    ) {
        if std::env::var_os("EDGELESS_EVIDENCE_DIR").is_some() {
            for (theme, name) in [
                (PlaygroundTheme::Light, "light"),
                (PlaygroundTheme::Dark, "dark"),
            ] {
                app.update(|cx| {
                    assert!(
                        win.update(cx, |view, _, cx| view.set_theme(theme, cx))
                            .is_ok()
                    );
                });
                frame(app, win, hw);
                maybe_save_png(app, win, &format!("edgeless-media-view-{name}.png"));
            }
        }
    }
}
