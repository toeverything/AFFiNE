//! Regression tests for Page-mode image drag-handle stretch alignment and
//! host-managed async image loading vs confirmed failure transitions.

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{AppContext, HeadlessPlatform, MouseMoveEvent, PlatformInput, point, px};

use crate::{DocState, PlaygroundOptions, PlaygroundView};

fn new_single_page_doc(ws_id: &str, client_id: u64, page_id: &str, title: &str) -> DocState {
    let mut doc = DocState::new(ws_id, client_id).unwrap();
    doc.workspace.initialize_meta().unwrap();
    doc.workspace.create_page(page_id, title, 1).unwrap();
    let page = doc.workspace.ensure_page(page_id).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: title.into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "p-note",
        BlockSpec::Note {
            xywh: Some("[0,0,800,600]".into()),
        },
        Some("p-root"),
        None,
        2,
    )
    .unwrap();
    doc
}

#[test]
fn host_managed_images_show_loading_until_ready_or_confirmed_failure() {
    use std::task::Poll;

    let platform = HeadlessPlatform::new(1000, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let mut doc = new_single_page_doc("ws-host-img", 41, "doc-host-img", "Host Images");
    let page = doc.workspace.ensure_page("doc-host-img").unwrap();
    page.add_block(
        "p-above",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Above image".into(),
        },
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    page.add_block(
        "blk-pending",
        BlockSpec::Image {
            source_id: "img-pending".into(),
            caption: "Loaded caption".into(),
            width: 320.0,
            height: 200.0,
            xywh: None,
        },
        Some("p-note"),
        None,
        4,
    )
    .unwrap();
    page.add_block(
        "blk-fail",
        BlockSpec::Image {
            source_id: "img-fail".into(),
            caption: String::new(),
            width: 320.0,
            height: 200.0,
            xywh: None,
        },
        Some("p-note"),
        None,
        5,
    )
    .unwrap();

    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(
                    PlaygroundOptions {
                        host_manages_blobs: true,
                        ..PlaygroundOptions::default()
                    },
                    cx,
                );
                v.set_document(doc, cx);
                v.set_active_page_id("doc-host-img", cx);
                v
            })
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    let text_of = |block_id: &str| {
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot()
                    .elements
                    .get(&format!("page.block.{block_id}"))
                    .and_then(|e| e.text.clone())
                    .unwrap_or_default()
            })
            .unwrap()
        })
    };

    // Frame 1: before blobs arrive, both images render Loading instead of Image loading failed.
    assert_eq!(text_of("blk-pending"), "Loading image");
    assert_eq!(text_of("blk-fail"), "Loading image");

    // A document refresh while host_manages_blobs is true must never flip Loading to failed.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edit_document(cx, |_| {});
        })
        .unwrap();
    });
    assert_eq!(text_of("blk-pending"), "Loading image");
    assert_eq!(text_of("blk-fail"), "Loading image");

    // Confirmed failure transitions only img-fail to Image loading failed.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_embedded_image_blobs([("img-fail".to_string(), Poll::Ready(None))], cx);
        })
        .unwrap();
    });
    assert_eq!(text_of("blk-pending"), "Loading image");
    assert_eq!(text_of("blk-fail"), "Image loading failed.");

    // Valid PNG arrival decodes img-pending to Ready (showing its caption).
    let png = {
        let img = image::RgbaImage::from_pixel(16, 12, image::Rgba([40, 120, 220, 255]));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    };
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_embedded_image_blobs([("img-pending".to_string(), Poll::Ready(Some(png)))], cx);
        })
        .unwrap();
    });
    for _ in 0..8 {
        platform.run_until_parked();
        if text_of("blk-pending") == "Loaded caption" {
            break;
        }
    }
    assert_eq!(text_of("blk-pending"), "Loaded caption");
    assert_eq!(text_of("blk-fail"), "Image loading failed.");
}

#[test]
fn image_drag_handle_stretch_aligns_with_image_bounds_across_alignments_and_scroll() {
    let platform = HeadlessPlatform::new(1280, 900, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let mut doc = new_single_page_doc("ws-img-handle", 42, "doc-img-handle", "Image Handle");
    let page = doc.workspace.ensure_page("doc-img-handle").unwrap();
    page.add_block(
        "p-h2",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H2,
            text: "Workspace Overview".into(),
        },
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    let image_ids = [
        ("left", "img-left"),
        ("center", "img-center"),
        ("right", "img-right"),
    ];
    for (idx, (align, id)) in image_ids.iter().enumerate() {
        page.add_block(
            *id,
            BlockSpec::Image {
                source_id: "img-blob".into(),
                caption: String::new(),
                width: 520.0,
                height: 300.0,
                xywh: None,
            },
            Some("p-note"),
            None,
            4 + idx as u64,
        )
        .unwrap();
        page.set_block_prop(
            id,
            "prop:textAlign",
            y_octo::SessionValue::Any(y_octo::Any::String((*align).into())),
            10 + idx as u64,
        )
        .unwrap();
    }
    let png = {
        let img = image::RgbaImage::from_pixel(400, 260, image::Rgba([80, 140, 210, 255]));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    };
    doc.blobs
        .insert("img-blob".into(), std::sync::Arc::new(png));

    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(PlaygroundOptions::default(), cx);
                v.set_document(doc, cx);
                v.set_active_page_id("doc-img-handle", cx);
                v
            })
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    let move_to = |x: f32, y: f32| {
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: None,
            modifiers: Default::default(),
        }));
    };
    for _ in 0..8 {
        platform.run_until_parked();
        hw.request_frame();
    }

    for (align, id) in image_ids {
        // Scroll so the target image sits cleanly in view (tests non-zero scroll too).
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                if let Some(layout) = v.flow_layout()
                    && let Some(block) = layout.block(id)
                {
                    v.scroll_y = (block.y - 140.0).max(0.0);
                    cx.notify();
                }
            })
            .unwrap();
        });
        hw.request_frame();
        let snap = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let img_bounds = snap
            .elements
            .get(&format!("page.block.{id}"))
            .unwrap_or_else(|| panic!("image block {id} ({align}) visible"))
            .bounds;

        // Hover the image to reveal its resting drag handle.
        move_to(
            img_bounds.x + img_bounds.width * 0.5,
            img_bounds.y + img_bounds.height * 0.5,
        );
        hw.request_frame();
        let rest_snap = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let rest_handle = rest_snap
            .elements
            .get("overlay.drag_handle")
            .unwrap_or_else(|| panic!("resting drag handle for {align}"))
            .bounds;

        // Move onto the drag handle and advance 300 ms so stretch completes to 1.0.
        move_to(
            rest_handle.x + rest_handle.width * 0.5,
            rest_handle.y + rest_handle.height * 0.5,
        );
        platform.advance_clock(std::time::Duration::from_millis(300));
        hw.request_frame();
        let stretched_snap = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let stretched_handle = stretched_snap
            .elements
            .get("overlay.drag_handle")
            .unwrap_or_else(|| panic!("stretched drag handle for {align}"))
            .bounds;

        assert!(
            stretched_handle.y >= img_bounds.y - 1.0,
            "{align}: stretched handle top {} must not overshoot image top {}",
            stretched_handle.y,
            img_bounds.y
        );
        assert!(
            stretched_handle.y + stretched_handle.height <= img_bounds.y + img_bounds.height + 1.0,
            "{align}: stretched handle bottom {} must not overshoot image bottom {}",
            stretched_handle.y + stretched_handle.height,
            img_bounds.y + img_bounds.height
        );
        assert!(
            (rest_handle.height - 24.0).abs() < 1.0,
            "{align}: resting drag handle {} stays at 24 px first-line target",
            rest_handle.height
        );
        assert!(
            stretched_handle.height > rest_handle.height + 100.0
                && (stretched_handle.height - img_bounds.height).abs() < 1.0,
            "{align}: stretched handle height {} must expand to tall image height {}",
            stretched_handle.height,
            img_bounds.height
        );

        // Moving the pointer down along the stretched handle must keep it hot.
        move_to(
            stretched_handle.x + stretched_handle.width * 0.5,
            stretched_handle.y + stretched_handle.height * 0.75,
        );
        hw.request_frame();
        let still_hot = app.update(|cx| {
            win.update(cx, |v, _, _| v.overlays().drag_handle_hot())
                .unwrap()
        });
        assert!(
            still_hot,
            "{align}: moving along stretched handle must keep drag_handle_hot true"
        );
    }
}

#[test]
fn host_missing_recovers_on_retry_corrupt_stays_failed_and_offline_roundtrip_reconciles() {
    use std::{sync::Arc, task::Poll};

    let platform = HeadlessPlatform::new(1000, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let mut doc = DocState::new("ws-p1-1", 43).unwrap();
    doc.workspace.initialize_meta().unwrap();
    for (page_id, title) in [("page-a", "Page A"), ("page-b", "Page B")] {
        doc.workspace.create_page(page_id, title, 1).unwrap();
        let page = doc.workspace.ensure_page(page_id).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: title.into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "p-note",
            BlockSpec::Note {
                xywh: Some("[0,0,800,600]".into()),
            },
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
    }
    let page_a = doc.workspace.ensure_page("page-a").unwrap();
    page_a
        .add_block(
            "blk-retry",
            BlockSpec::Image {
                source_id: "img-retry".into(),
                caption: "Recovered caption".into(),
                width: 320.0,
                height: 200.0,
                xywh: None,
            },
            Some("p-note"),
            None,
            3,
        )
        .unwrap();
    page_a
        .add_block(
            "blk-corrupt",
            BlockSpec::Image {
                source_id: "img-corrupt".into(),
                caption: String::new(),
                width: 320.0,
                height: 200.0,
                xywh: None,
            },
            Some("p-note"),
            None,
            4,
        )
        .unwrap();
    let page_b = doc.workspace.ensure_page("page-b").unwrap();
    page_b
        .add_block(
            "blk-b-text",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "No images here".into(),
            },
            Some("p-note"),
            None,
            3,
        )
        .unwrap();
    doc.blobs.insert(
        "img-corrupt".into(),
        Arc::new(b"not-a-valid-image".to_vec()),
    );

    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(
                    PlaygroundOptions {
                        host_manages_blobs: true,
                        ..PlaygroundOptions::default()
                    },
                    cx,
                );
                v.set_document(doc, cx);
                v.set_active_page_id("page-a", cx);
                v
            })
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    let text_of = |block_id: &str| {
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot()
                    .elements
                    .get(&format!("page.block.{block_id}"))
                    .and_then(|e| e.text.clone())
                    .unwrap_or_default()
            })
            .unwrap()
        })
    };

    // 1. Corrupt bytes settle to Unavailable and never re-enter decode on refresh_document.
    for _ in 0..8 {
        platform.run_until_parked();
        if text_of("blk-corrupt") == "Image loading failed." {
            break;
        }
    }
    assert_eq!(text_of("blk-corrupt"), "Image loading failed.");
    assert_eq!(text_of("blk-retry"), "Loading image");
    let rev_before_corrupt_refresh =
        app.update(|cx| win.update(cx, |v, _, _| v.images.rev()).unwrap());
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edit_document(cx, |_| {});
            v.edit_document(cx, |_| {});
            #[cfg(not(target_family = "wasm"))]
            assert!(!v.images.has_pending_local_decode("img-corrupt"));
        })
        .unwrap();
    });
    platform.run_until_parked();
    let rev_after_corrupt_refresh =
        app.update(|cx| win.update(cx, |v, _, _| v.images.rev()).unwrap());
    assert_eq!(
        rev_before_corrupt_refresh, rev_after_corrupt_refresh,
        "corrupt bytes must not re-enter decode on repeated refresh_document"
    );

    // 2. Host confirms img-retry missing -> Unavailable, then later retry writes real PNG via
    //    extend_synced -> decodes to Ready, and subsequent refreshes decode 0 extra times.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_embedded_image_blobs([("img-retry".to_string(), Poll::Ready(None))], cx);
        })
        .unwrap();
    });
    assert_eq!(text_of("blk-retry"), "Image loading failed.");

    let png = {
        let img = image::RgbaImage::from_pixel(16, 12, image::Rgba([40, 160, 90, 255]));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        Arc::new(out)
    };
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edit_document(cx, |doc| {
                doc.blobs
                    .extend_synced([("img-retry".to_string(), png.clone())]);
            });
        })
        .unwrap();
    });
    for _ in 0..8 {
        platform.run_until_parked();
        if text_of("blk-retry") == "Recovered caption" {
            break;
        }
    }
    assert_eq!(text_of("blk-retry"), "Recovered caption");
    let rev_after_ready = app.update(|cx| win.update(cx, |v, _, _| v.images.rev()).unwrap());
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edit_document(cx, |_| {});
            v.edit_document(cx, |_| {});
            #[cfg(not(target_family = "wasm"))]
            assert!(!v.images.has_pending_local_decode("img-retry"));
        })
        .unwrap();
    });
    platform.run_until_parked();
    let rev_after_two_refreshes =
        app.update(|cx| win.update(cx, |v, _, _| v.images.rev()).unwrap());
    assert_eq!(
        rev_after_ready, rev_after_two_refreshes,
        "recovered Ready image must decode once across repeated refreshes"
    );

    // 3. Offline A -> B -> A roundtrip with missing image: reconcile clears missing_bytes on B
    //    so returning to A cleanly re-marks Unavailable instead of early-returning with no slot.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_host_manages_blobs(false, cx);
            v.edit_document(cx, |doc| {
                doc.blobs = Default::default();
            });
            v.images.clear();
            v.set_active_page_id("page-a", cx);
        })
        .unwrap();
    });
    assert_eq!(text_of("blk-retry"), "Image loading failed.");
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.set_active_page_id("page-b", cx))
            .unwrap();
    });
    let _ = text_of("blk-b-text");
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.set_active_page_id("page-a", cx))
            .unwrap();
    });
    assert_eq!(
        text_of("blk-retry"),
        "Image loading failed.",
        "offline A -> B -> A roundtrip must restore Unavailable slot"
    );
}

#[test]
fn tall_image_drag_handle_hits_cold_from_lower_side_mid_stretch_and_scrolled_first_line() {
    use ui::{MouseButton, MouseDownEvent, MouseUpEvent};

    let platform = HeadlessPlatform::new(1280, 720, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let mut doc = new_single_page_doc("ws-tall-hit", 44, "doc-tall-hit", "Tall Hit");
    let page = doc.workspace.ensure_page("doc-tall-hit").unwrap();
    page.add_block(
        "img-tall",
        BlockSpec::Image {
            source_id: "img-tall-blob".into(),
            caption: String::new(),
            width: 520.0,
            height: 360.0,
            xywh: None,
        },
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    for i in 0..24 {
        page.add_block(
            &format!("p-below-{i}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!(
                    "Trailing paragraph {i} so scroll pushes the image first line off-screen"
                ),
            },
            Some("p-note"),
            None,
            4 + i as u64,
        )
        .unwrap();
    }
    let png = {
        let img = image::RgbaImage::from_pixel(520, 360, image::Rgba([90, 130, 200, 255]));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    };
    doc.blobs
        .insert("img-tall-blob".into(), std::sync::Arc::new(png));

    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(PlaygroundOptions::default(), cx);
                v.set_document(doc, cx);
                v.set_active_page_id("doc-tall-hit", cx);
                v
            })
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    let move_to = |x: f32, y: f32, pressed: Option<MouseButton>| {
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: pressed,
            modifiers: Default::default(),
        }));
    };
    let mouse_down = |x: f32, y: f32| {
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        }));
    };
    let mouse_up = |x: f32, y: f32| {
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Default::default(),
            click_count: 1,
        }));
    };
    for _ in 0..8 {
        platform.run_until_parked();
        hw.request_frame();
    }
    let img_bounds = app.update(|cx| {
        win.update(cx, |_, w, _| {
            w.frame_snapshot()
                .elements
                .get("page.block.img-tall")
                .expect("img-tall visible")
                .bounds
        })
        .unwrap()
    });
    let gutter_x = img_bounds.x - 12.0;
    let lower_y = img_bounds.y + img_bounds.height * 0.75;

    // 1. Cold-start horizontal move from 75% height directly into left gutter hits immediately.
    move_to(img_bounds.x + 120.0, lower_y, None);
    hw.request_frame();
    move_to(gutter_x, lower_y, None);
    hw.request_frame();
    let hot = app.update(|cx| {
        win.update(cx, |v, _, _| v.overlays().drag_handle_hot())
            .unwrap()
    });
    assert!(
        hot,
        "cold horizontal move from 75% height into gutter must hit drag handle"
    );
    mouse_down(gutter_x, lower_y);
    move_to(gutter_x, lower_y + 12.0, Some(MouseButton::Left));
    hw.request_frame();
    let dragged = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.overlays().dragged_block().map(str::to_owned)
        })
        .unwrap()
    });
    assert_eq!(dragged.as_deref(), Some("img-tall"));
    mouse_up(gutter_x, lower_y + 12.0);
    hw.request_frame();

    // 2. Mid-stretch animation (80 ms into 200 ms stretch) press still hits and starts drag.
    move_to(img_bounds.x + 120.0, lower_y, None);
    hw.request_frame();
    move_to(gutter_x, lower_y, None);
    platform.advance_clock(std::time::Duration::from_millis(80));
    hw.request_frame();
    mouse_down(gutter_x, lower_y);
    move_to(gutter_x, lower_y + 12.0, Some(MouseButton::Left));
    hw.request_frame();
    let mid_dragged = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.overlays().dragged_block().map(str::to_owned)
        })
        .unwrap()
    });
    assert_eq!(mid_dragged.as_deref(), Some("img-tall"));
    mouse_up(gutter_x, lower_y + 12.0);
    hw.request_frame();

    // 3. Scroll so the first line of the tall image is off-screen above the viewport:
    //    lower gutter still hits and starts drag.
    let scrolled_first_line_y = app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let block_y = v.flow_layout().unwrap().block("img-tall").unwrap().y;
            v.scroll_y = block_y + 120.0;
            cx.notify();
            block_y - v.scroll_y
        })
        .unwrap()
    });
    hw.request_frame();
    let actual_scroll_top_y = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let block_y = v.flow_layout().unwrap().block("img-tall").unwrap().y;
            block_y - v.scroll_y
        })
        .unwrap()
    });
    assert!(
        scrolled_first_line_y < 0.0 && actual_scroll_top_y < 0.0,
        "tall image first line must be scrolled off-screen above viewport (got {actual_scroll_top_y})"
    );
    let scrolled_y = 200.0;
    move_to(img_bounds.x + 120.0, scrolled_y, None);
    hw.request_frame();
    move_to(gutter_x, scrolled_y, None);
    hw.request_frame();
    let scrolled_hot = app.update(|cx| {
        win.update(cx, |v, _, _| v.overlays().drag_handle_hot())
            .unwrap()
    });
    assert!(
        scrolled_hot,
        "scrolled tall image with first line off-screen must still hit drag handle"
    );
    mouse_down(gutter_x, scrolled_y);
    move_to(gutter_x, scrolled_y + 12.0, Some(MouseButton::Left));
    hw.request_frame();
    let scrolled_dragged = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.overlays().dragged_block().map(str::to_owned)
        })
        .unwrap()
    });
    assert_eq!(scrolled_dragged.as_deref(), Some("img-tall"));
    mouse_up(gutter_x, scrolled_y + 12.0);
}
