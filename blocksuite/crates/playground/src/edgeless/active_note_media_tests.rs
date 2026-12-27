//! End-to-end tests for Edgeless Active Note media, structure, and gates under camera zoom and
//! pan: image resize preview and write-back from every corner, caption editing and the lightbox,
//! read-only gates, block drag-handle reordering, linked-doc card `params`, the Page-flow pass
//! that only database Notes pay for, table carets in an embedded view, and the phone table bar.

use std::{sync::Arc, time::Duration};

use blocksuite_editor::block_flow::FlowRect;
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use ui::{AppContext, Modifiers};
use y_octo::{Any, SessionValue};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundTheme, PlaygroundView, room_client::DocState,
    showcase::seed_showcase_doc,
};

use super::{
    active_note_interaction_tests::{
        TestHandles, center, child_ids, click_pt, enter_note_edit, first_note_id, is_editing_note,
        mouse, new_page_doc, spawn_edgeless_view, spawn_edgeless_view_with, type_ascii, undo,
    },
    edgeless_canvas_media_tests::{frame, save_evidence},
};

fn image_note_doc(room: &str, client_id: u64) -> DocState {
    let mut doc = new_page_doc(room, client_id);
    let png_bytes: Vec<u8> = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    doc.blobs.insert("img-blob-1".into(), Arc::new(png_bytes));
    let _ = doc
        .workspace
        .page_mut(HOME_PAGE_ID)
        .unwrap()
        .structural_edit(300, |p| {
            p.add_block(
                "note-img",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,480]".into()),
                },
                Some("root"),
                None,
                300,
            )?;
            p.add_block(
                "img-1",
                BlockSpec::Image {
                    source_id: "img-blob-1".into(),
                    caption: "Initial caption".into(),
                    width: 320.0,
                    height: 180.0,
                    xywh: None,
                },
                Some("note-img"),
                None,
                300,
            )?;
            p.add_block(
                "callout-1",
                BlockSpec::Callout {
                    icon: String::new(),
                    background_color: None,
                },
                Some("note-img"),
                None,
                300,
            )?;
            Ok(())
        });
    doc
}

fn image_width(app: &ui::ApplicationHandle, win: ui::WindowHandle<PlaygroundView>) -> f64 {
    app.update(|cx| {
        win.read(cx)
            .unwrap()
            .page_snapshot()
            .unwrap()
            .block("img-1")
            .unwrap()
            .props
            .get("prop:width")
            .and_then(|v| v.as_f64())
            .unwrap_or_default()
    })
}

#[test]
fn active_note_image_resize_caption_and_lightbox() {
    let (platform, app, win, hw) = spawn_edgeless_view(
        image_note_doc("active-note-media", 53),
        PlaygroundTheme::Light,
    );
    enter_note_edit(&app, win, &hw, &platform, "note-img", (-80.0, -50.0), 1.5);

    let snap = frame(&app, win, &hw);
    let (ix, iy) = center(&snap.elements["page.block.img-1.image_card"].bounds);
    click_pt(&platform, &hw, ix, iy, 1, Modifiers::default());
    let snap_sel = frame(&app, win, &hw);
    for suffix in ["resize_nw", "resize_ne", "resize_sw", "resize_se"] {
        assert!(
            snap_sel
                .elements
                .contains_key(&format!("page.block.img-1.{suffix}"))
        );
    }
    save_evidence(&app, win, "active-note-image-selected-light.png");

    // Resize from the south-east corner: the Note shows the live width, and the release writes
    // exactly that width.
    let (hx, hy) = center(&snap_sel.elements["page.block.img-1.resize_se"].bounds);
    mouse(&hw, &platform, "down", hx, hy);
    mouse(&hw, &platform, "drag", hx + 30.0, hy + 30.0);
    mouse(&hw, &platform, "drag", hx + 60.0, hy + 60.0);
    let _ = frame(&app, win, &hw);
    let (preview_w, painted_w) = app.update(|cx| {
        let v = win.read(cx).unwrap();
        let preview = v.image_resize_drag.as_ref().unwrap().preview_w;
        let (_, layout, _) = v.active_overlay_target().unwrap();
        let painted = layout.block("img-1").unwrap().body.image_box().unwrap().w;
        (preview, painted)
    });
    assert!(preview_w > 320.0, "the drag grows the image");
    assert_eq!(painted_w, preview_w, "the Note paints the live width");
    mouse(&hw, &platform, "up", hx + 60.0, hy + 60.0);
    assert_eq!(image_width(&app, win), f64::from(preview_w));
    undo(&app, win);
    assert_eq!(image_width(&app, win), 320.0);

    let snap_sel = frame(&app, win, &hw);
    let cap_b = snap_sel.elements["page.block.img-1.caption"].bounds;
    click_pt(
        &platform,
        &hw,
        cap_b.x + cap_b.width - 4.0,
        cap_b.y + cap_b.height * 0.5,
        1,
        Modifiers::default(),
    );
    assert!(app.update(|cx| win.read(cx).unwrap().caption_editor.is_some()));
    type_ascii(&app, win, &hw, &platform, "!");
    let _ = frame(&app, win, &hw);
    let cap_after = app.update(|cx| {
        match &win
            .read(cx)
            .unwrap()
            .page_snapshot()
            .unwrap()
            .block("img-1")
            .unwrap()
            .content
        {
            BlockContent::Image { caption, .. } => caption.clone(),
            _ => unreachable!(),
        }
    });
    assert_eq!(cap_after, "Initial caption!");

    let snap = frame(&app, win, &hw);
    let (ix, iy) = center(&snap.elements["page.block.img-1.image_card"].bounds);
    click_pt(&platform, &hw, ix, iy, 2, Modifiers::default());
    platform.advance_clock(Duration::from_millis(200));
    let snap_lb = frame(&app, win, &hw);
    assert!(snap_lb.elements.contains_key("overlay.image_lightbox"));
    assert!(
        app.update(|cx| win.read(cx).unwrap().caption_editor.is_none()),
        "the lightbox ends the caption edit under it"
    );
    assert!(!snap_lb.elements.contains_key("edgeless.caption_caret"));
    save_evidence(&app, win, "active-note-image-lightbox-light.png");
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.set_theme(PlaygroundTheme::Dark, cx))
            .unwrap();
    });
    platform.run_until_parked();
    let _ = frame(&app, win, &hw);
    save_evidence(&app, win, "active-note-image-lightbox-dark.png");
}

#[test]
fn active_note_edgeless_readonly_blocks_database_image_resize_and_callout_writes() {
    let (platform, app, win, _hw) = spawn_edgeless_view_with(
        image_note_doc("active-note-readonly", 55),
        PlaygroundTheme::Light,
        true,
    );
    let blocks_before = child_ids(&app, win, "note-img");
    type Gate = fn(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> bool;
    let gates: [(&str, Gate); 3] = [
        ("database writes", |v, _, _| v.is_database_write_readonly()),
        ("callout child", |v, w, cx| {
            !v.focus_or_create_callout_child("callout-1", w, cx)
        }),
        ("image resize", |v, w, cx| {
            v.image_resize_drag = Some(crate::ImageResizeDrag {
                block_id: "img-1".into(),
                side: crate::overlays::ImageResizeSide::Right,
                start_x: 0.0,
                start_w: 320.0,
                start_h: 180.0,
                max_w: 600.0,
                aspect: 180.0 / 320.0,
                align: blocksuite_playground_doc::read::TextAlign::Left,
                preview_w: 400.0,
                preview_h: 225.0,
                moved: true,
                via_touch: false,
            });
            v.finish_image_resize_drag(w, cx);
            v.page_snapshot()
                .and_then(|s| s.block("img-1"))
                .and_then(|n| n.props.get("prop:width"))
                .and_then(|w| w.as_f64())
                == Some(320.0)
        }),
    ];
    for (name, gate) in gates {
        let held = app.update(|cx| win.update(cx, |v, w, cx| gate(v, w, cx)).unwrap());
        platform.run_until_parked();
        assert!(held, "edgeless read-only must block {name}");
    }
    assert_eq!(child_ids(&app, win, "note-img"), blocks_before);
}

#[test]
fn active_note_drag_handle_reorders_blocks_in_one_undo_step() {
    let mut doc = new_page_doc("active-note-dnd", 56);
    let _ = doc
        .workspace
        .page_mut(HOME_PAGE_ID)
        .unwrap()
        .structural_edit(400, |p| {
            p.add_block(
                "note-dnd",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,360]".into()),
                },
                Some("root"),
                None,
                400,
            )?;
            for (id, text) in [("p-a", "Alpha"), ("p-b", "Bravo"), ("p-c", "Charlie")] {
                p.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: text.into(),
                    },
                    Some("note-dnd"),
                    None,
                    400,
                )?;
            }
            Ok(())
        });
    let (platform, app, win, hw) = spawn_edgeless_view(doc, PlaygroundTheme::Light);
    enter_note_edit(&app, win, &hw, &platform, "note-dnd", (-120.0, -60.0), 1.25);
    let screen = |id: &str| {
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            let (_, l, t) = v.active_overlay_target()?;
            Some(t?.rect_to_screen(&l.block(id)?.rect()))
        })
        .expect("block rect")
    };

    let a = screen("p-a");
    mouse(&hw, &platform, "move", a.x + 20.0, a.y + a.h * 0.5);
    let snap = frame(&app, win, &hw);
    let handle = snap
        .elements
        .get("overlay.drag_handle")
        .expect("drag handle on the hovered Note block")
        .bounds;
    let (hx, hy) = center(&handle);
    let c = screen("p-c");
    mouse(&hw, &platform, "down", hx, hy);
    mouse(&hw, &platform, "drag", hx + 4.0, hy + 20.0);
    mouse(&hw, &platform, "drag", c.x + 20.0, c.bottom() - 2.0);
    let snap = frame(&app, win, &hw);
    assert!(snap.elements.contains_key("overlay.drop_indicator"));
    mouse(&hw, &platform, "up", c.x + 20.0, c.bottom() - 2.0);

    assert_eq!(child_ids(&app, win, "note-dnd"), ["p-b", "p-c", "p-a"]);
    assert!(is_editing_note(&app, win));
    undo(&app, win);
    assert_eq!(child_ids(&app, win, "note-dnd"), ["p-a", "p-b", "p-c"]);
}

#[test]
fn active_note_linked_doc_card_opens_with_its_params() {
    let mut doc = new_page_doc("active-note-embed", 57);
    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
    let _ = page.structural_edit(500, |p| {
        p.add_block(
            "note-embed",
            BlockSpec::Note {
                xywh: Some("[0,0,640,360]".into()),
            },
            Some("root"),
            None,
            500,
        )?;
        p.add_block(
            "embed-1",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc-target".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
            Some("note-embed"),
            None,
            500,
        )?;
        Ok(())
    });
    page.set_block_prop(
        "embed-1",
        "prop:params",
        SessionValue::Any(Any::Object(Box::new(
            [
                ("mode".to_string(), Any::String("edgeless".into())),
                (
                    "elementIds".to_string(),
                    Any::Array(vec![Any::String("e1".into())]),
                ),
            ]
            .into_iter()
            .collect(),
        ))),
        501,
    )
    .unwrap();
    let (platform, app, win, hw) = spawn_edgeless_view(doc, PlaygroundTheme::Light);
    enter_note_edit(
        &app,
        win,
        &hw,
        &platform,
        "note-embed",
        (-80.0, -50.0),
        0.75,
    );
    let snap = frame(&app, win, &hw);
    let (ex, ey) = center(&snap.elements["page.block.embed-1.embed_card"].bounds);
    click_pt(&platform, &hw, ex, ey, 2, Modifiers::default());
    let url = app
        .update(|cx| win.read(cx).unwrap().last_opened_link_url.clone())
        .expect("the card opens its URL");
    assert!(url.contains("/doc-target?"), "{url}");
    assert!(url.contains("mode=edgeless"), "{url}");
    assert!(url.contains("elementIds=e1"), "{url}");
}

#[test]
fn active_note_page_flow_pass_runs_only_for_database_notes_and_only_on_change() {
    let cases: [(&str, Option<&str>, u64); 2] = [
        ("plain note", None, 0),
        ("database note", Some("showcase-database"), 1),
    ];
    for (name, database, expected) in cases {
        let (doc, note_id) = match database {
            None => {
                let mut doc = new_page_doc("active-note-flow", 58);
                let _ = doc
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .structural_edit(600, |p| {
                        p.add_block(
                            "note-plain",
                            BlockSpec::Note {
                                xywh: Some("[0,0,640,360]".into()),
                            },
                            Some("root"),
                            None,
                            600,
                        )?;
                        p.add_block(
                            "p-1",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Plain".into(),
                            },
                            Some("note-plain"),
                            None,
                            600,
                        )?;
                        Ok(())
                    });
                (doc, "note-plain".to_string())
            }
            Some(_) => (seed_showcase_doc().unwrap(), String::new()),
        };
        let (platform, app, win, hw) = spawn_edgeless_view(doc, PlaygroundTheme::Light);
        let note_id = if note_id.is_empty() {
            first_note_id(&app, win)
        } else {
            note_id
        };
        enter_note_edit(&app, win, &hw, &platform, &note_id, (-40.0, -30.0), 1.0);
        if let Some(db) = database {
            let has_db = app.update(|cx| {
                let v = win.read(cx).unwrap();
                v.active_overlay_target()
                    .is_some_and(|(_, l, _)| l.block(db).is_some())
            });
            assert!(has_db, "{name}: the edited Note holds the database");
        }
        for _ in 0..3 {
            let _ = frame(&app, win, &hw);
        }
        mouse(&hw, &platform, "move", 300.0, 300.0);
        let _ = frame(&app, win, &hw);
        let passes = app.update(|cx| win.read(cx).unwrap().active_note_flow.passes);
        assert_eq!(passes, expected, "{name}");
    }
}

fn table_note_doc(room: &str, client_id: u64) -> DocState {
    let mut doc = new_page_doc(room, client_id);
    let _ = doc
        .workspace
        .page_mut(HOME_PAGE_ID)
        .unwrap()
        .structural_edit(700, |p| {
            p.add_block(
                "note-tbl",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,420]".into()),
                },
                Some("root"),
                None,
                700,
            )?;
            p.add_block(
                "tbl-1",
                BlockSpec::Table {
                    rows: vec![
                        vec!["Hello World".into(), "".into()],
                        vec!["".into(), "".into()],
                    ],
                },
                Some("note-tbl"),
                None,
                700,
            )?;
            Ok(())
        });
    doc
}

/// Window point of UTF-16 offset `off` in the first table cell, mapped through the camera
/// into a canvas whose top-left corner is at window point `canvas`.
fn first_cell_caret(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    off: usize,
    canvas: (f32, f32),
) -> (f32, f32) {
    app.update(|cx| {
        let v = win.read(cx).unwrap();
        let layout = v.edgeless.cached_block_layout("note-tbl", true).unwrap();
        let info = v.edgeless.authoring.painted_items.iter();
        let info = info.clone().find(|i| i.id == "note-tbl").unwrap();
        let b = layout.block("tbl-1").unwrap();
        let c = b.body.table_cells.first().unwrap();
        let (x, _) = c.text.caret(off);
        let lh = c.text.line_height();
        let pad = blocksuite_editor::edgeless::NOTE_CARD_PADDING;
        let wx = info.rect.x + (pad + b.x + c.text_origin.0 + x) * info.scale;
        let wy = info.rect.y + (pad + b.y + c.text_origin.1 + lh * 0.5) * info.scale;
        let s = v.edgeless.camera.world_to_screen(
            ui::point(ui::px(wx), ui::px(wy)),
            ui::point(ui::px(canvas.0), ui::px(canvas.1)),
        );
        (f32::from(s.x), f32::from(s.y))
    })
}

#[test]
fn active_note_table_caret_aligns_in_an_embedded_view() {
    let (platform, app, win, hw) = spawn_edgeless_view(
        table_note_doc("active-note-embedded", 61),
        PlaygroundTheme::Light,
    );
    enter_note_edit(&app, win, &hw, &platform, "note-tbl", (-60.0, -40.0), 0.75);
    // The host places the view at (240, 86) of its window, without the top bar.
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.hide_chrome = true;
            v.embedded_probe.set(Some((240.0, 86.0, 1040.0, 714.0)));
        })
        .unwrap();
    });
    let (sx, sy) = first_cell_caret(&app, win, 5, (240.0, 86.0));
    let selection = app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let event = ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(sx), ui::px(sy)),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            };
            v.on_edgeless_left_down(&event, w, cx);
            v.active_table_cell().map(|c| c.input.shown_selection().0)
        })
        .unwrap()
    });
    assert_eq!(
        selection,
        Some(5..5),
        "the press lands on the pressed character"
    );
    let t = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .active_overlay_target()
            .unwrap()
            .2
            .unwrap()
    });
    let (lx, ly) = t.screen_to_local(sx, sy);
    let back = t.rect_to_screen(&FlowRect::new(lx, ly, 0.0, 0.0));
    assert!((back.x - sx).abs() < 0.01 && (back.y - sy).abs() < 0.01);
}

fn spawn_phone_edgeless_view(doc: DocState) -> TestHandles {
    let platform = ui::HeadlessPlatform::new(390, 844, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    let mut view = PlaygroundView::with_options(
                        crate::PlaygroundOptions {
                            mode: PlaygroundMode::Edgeless,
                            form_factor: crate::FormFactor::Phone,
                            ..Default::default()
                        },
                        cx,
                    );
                    view.set_document(doc, cx);
                    view
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    platform.run_until_parked();
    let _ = frame(&app, win, &hw);
    (platform, app, win, hw)
}

#[test]
fn phone_active_note_table_cell_focus_docks_the_page_touch_table_bar() {
    let (platform, app, win, hw) =
        spawn_phone_edgeless_view(table_note_doc("active-note-phone", 62));
    enter_note_edit(&app, win, &hw, &platform, "note-tbl", (-20.0, -40.0), 0.75);
    let snap = frame(&app, win, &hw);
    assert!(snap.elements.contains_key("chrome.edgeless_toolbar"));
    let (sx, sy) = first_cell_caret(&app, win, 5, {
        let o = app.update(|cx| win.read(cx).unwrap().canvas_origin());
        (f32::from(o.x), f32::from(o.y))
    });
    click_pt(&platform, &hw, sx, sy, 1, Modifiers::default());
    let snap = frame(&app, win, &hw);
    assert!(app.update(|cx| win.read(cx).unwrap().active_table_cell().is_some()));
    for id in ["overlay.table_toolbar", "overlay.table_toolbar.add_row"] {
        assert!(snap.elements.contains_key(id), "missing {id}");
    }
    assert!(!snap.elements.contains_key("chrome.edgeless_toolbar"));
    assert!(
        !snap
            .elements
            .keys()
            .any(|k| k.starts_with("overlay.table_hover."))
    );
    save_evidence(&app, win, "phone-active-note-table-bar-light.png");
}

#[test]
fn image_ne_corner_drag_resizes_in_page_and_active_note() {
    for (mode, zoom) in [("page", 1.0), ("note", 0.75), ("note", 1.0), ("note", 1.5)] {
        let (platform, app, win, hw) = spawn_edgeless_view(
            image_note_doc("image-ne-corner", 63),
            PlaygroundTheme::Light,
        );
        if mode == "page" {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.set_mode_immediate(PlaygroundMode::Page, cx)
                })
                .unwrap()
            });
            platform.run_until_parked();
        } else {
            enter_note_edit(&app, win, &hw, &platform, "note-img", (-80.0, -50.0), zoom);
        }
        let snap = frame(&app, win, &hw);
        let (ix, iy) = center(&snap.elements["page.block.img-1.image_card"].bounds);
        click_pt(&platform, &hw, ix, iy, 1, Modifiers::default());
        let snap = frame(&app, win, &hw);
        let (hx, hy) = center(&snap.elements["page.block.img-1.resize_ne"].bounds);
        mouse(&hw, &platform, "move", hx, hy);
        let _ = frame(&app, win, &hw);
        // The image is centered, so each edge moves half of the width change.
        let dx = 32.0 * zoom;
        mouse(&hw, &platform, "down", hx, hy);
        let _ = frame(&app, win, &hw);
        mouse(&hw, &platform, "drag", hx - dx * 0.5, hy + 4.0);
        mouse(&hw, &platform, "drag", hx - dx, hy + 8.0);
        // The release lands on the `More` chip of the toolbar inside the image.
        let snap = frame(&app, win, &hw);
        let (mx, my) = center(&snap.elements["overlay.image_toolbar.more"].bounds);
        mouse(&hw, &platform, "up", mx, my);
        assert_eq!(image_width(&app, win), 256.0, "{mode} at {zoom}x");
        undo(&app, win);
        assert_eq!(image_width(&app, win), 320.0, "{mode} at {zoom}x");
    }
}

#[test]
fn active_note_image_resize_owns_mouse_from_press_to_release_with_or_without_a_frame() {
    for zoom in [0.75, 1.0, 1.5] {
        for corner in ["nw", "ne", "sw", "se"] {
            let timings: &[(bool, bool)] = if corner == "ne" {
                &[(false, false), (true, false), (false, true), (true, true)]
            } else {
                &[(false, false), (false, true)]
            };
            for &(hover_before_press, draw_after_press) in timings {
                let case = format!(
                    "{corner} at {zoom}x, frame before press: {hover_before_press}, after press: {draw_after_press}"
                );
                let (platform, app, win, hw) = spawn_edgeless_view(
                    image_note_doc("image-resize-event-order", 76),
                    PlaygroundTheme::Light,
                );
                enter_note_edit(&app, win, &hw, &platform, "note-img", (-80.0, -50.0), zoom);
                let snap = frame(&app, win, &hw);
                let (ix, iy) = center(&snap.elements["page.block.img-1.image_card"].bounds);
                click_pt(&platform, &hw, ix, iy, 1, Modifiers::default());
                let snap = frame(&app, win, &hw);
                let (x, y) =
                    center(&snap.elements[&format!("page.block.img-1.resize_{corner}")].bounds);
                let dx = if corner.ends_with('w') { 32.0 } else { -32.0 } * zoom;
                let dy = if corner.starts_with('n') { 18.0 } else { -18.0 } * zoom;
                let position = |step| ui::point(ui::px(x + dx * step), ui::px(y + dy * step));
                if hover_before_press {
                    mouse(&hw, &platform, "move", x, y);
                    let _ = frame(&app, win, &hw);
                }
                hw.dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                    position: position(0.0),
                    button: ui::MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::default(),
                    first_mouse: false,
                }));
                if draw_after_press {
                    let _ = frame(&app, win, &hw);
                }
                for step in [0.5, 1.0] {
                    hw.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                        position: position(step),
                        pressed_button: Some(ui::MouseButton::Left),
                        modifiers: Modifiers::default(),
                    }));
                }
                hw.dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                    position: position(1.0),
                    button: ui::MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::default(),
                }));
                platform.run_until_parked();
                let width = || {
                    super::active_note_interaction_tests::reopen_v1(&app, win)
                        .block("img-1")
                        .unwrap()
                        .props["prop:width"]
                        .as_f64()
                        .unwrap()
                };
                assert_eq!(width(), 256.0, "{case}");
                undo(&app, win);
                assert_eq!(width(), 320.0, "{case}");
            }
        }
    }
}
