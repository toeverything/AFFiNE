//! Regression tests for desktop mouse vs mobile touch corner-handle image resize,
//! ultra-wide aspect preservation, missing-blob safety, and BMP header sniffing.

use blocksuite_playground_doc::read::{BlockContent, TextAlign as BlockAlign};
use ui::{
    AppContext, HeadlessPlatform, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PlatformInput, TouchEvent, TouchId, TouchPhase, point, px,
};

use super::{
    ImageToolbarAction, OverlayEvent, tests_image_and_slash_media::open_showcase_view,
    tests_media_picker_and_touch::encode_test_png,
};
use crate::{
    FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
};

#[test]
fn desktop_mouse_corner_resize_persists_across_render_frames() {
    let (d_plat, d_app, d_win, d_hw) = open_showcase_view();
    let tick = || {
        d_plat.run_until_parked();
        d_hw.request_frame();
        d_plat.run_until_parked();
    };
    tick();
    d_app.update(|cx| {
        d_win
            .update(cx, |v, w, cx| {
                let y = v
                    .flow_layout()
                    .unwrap()
                    .block("showcase-image")
                    .unwrap()
                    .rect()
                    .y
                    .max(0.0);
                v.scroll_y = (y - 160.0).clamp(0.0, v.max_scroll.max(0.0));
                v.dispatch_overlay(
                    OverlayEvent::SelectImageBlock("showcase-image".into()),
                    w,
                    cx,
                );
                v.dispatch_overlay(
                    OverlayEvent::ImageToolbarAction {
                        block_id: "showcase-image".into(),
                        action: ImageToolbarAction::Align(BlockAlign::Left),
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    tick();
    let handle_center = d_app.update(|cx| {
        d_win
            .update(cx, |_, w, _| {
                let b = w
                    .frame_snapshot()
                    .elements
                    .get("page.block.showcase-image.resize_se")
                    .expect("resize_se handle mounted")
                    .bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
            .unwrap()
    });
    d_hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: handle_center,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    }));
    tick();
    let drag_pos = point(handle_center.x - px(60.0), handle_center.y);
    d_hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: drag_pos,
        pressed_button: Some(MouseButton::Left),
        modifiers: Default::default(),
    }));
    // Render frame mid-drag: `handle_touch_gestures` runs with `active_touch_count() == 0`
    // and MUST NOT cancel the active mouse `image_resize_drag`.
    tick();
    let mid_box = d_app.update(|cx| {
        d_win
            .read_with(cx, |v, _| {
                let b = v
                    .flow_layout()
                    .unwrap()
                    .block("showcase-image")
                    .unwrap()
                    .body
                    .image_box()
                    .unwrap();
                (b.w, b.h)
            })
            .unwrap()
    });
    assert_eq!(mid_box, (260.0, 163.0));
    d_hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: drag_pos,
        modifiers: Default::default(),
        click_count: 1,
    }));
    tick();
    let committed = d_app.update(|cx| {
        d_win
            .read_with(cx, |v, _| {
                match &v
                    .page_snapshot()
                    .unwrap()
                    .block("showcase-image")
                    .unwrap()
                    .content
                {
                    BlockContent::Image { width, height, .. } => (*width, *height),
                    other => panic!("expected image block, got {other:?}"),
                }
            })
            .unwrap()
    });
    assert_eq!(committed, (Some(260.0), Some(163.0)));
}

#[test]
fn touch_image_toolbar_and_corner_handle_resize_plus_banner_and_bmp() {
    // 1. Phone touch window (`390x844`): tap image mounts `overlay.image_toolbar` + corner handles,
    //    and touch swipe on `resize_se` resizes the image without scrolling the page.
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            let mut opts = PlaygroundOptions::for_form_factor(FormFactor::Phone);
            opts.mode = PlaygroundMode::Page;
            cx.new(|cx| PlaygroundView::with_options(opts, cx))
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    let tick = || {
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
    };
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let y = v
                .flow_layout()
                .unwrap()
                .block("showcase-image")
                .unwrap()
                .rect()
                .y
                .max(0.0);
            v.scroll_y = (y - 380.0).clamp(0.0, (v.max_scroll - 120.0).max(0.0));
            cx.notify();
        })
        .unwrap();
    });
    tick();
    let (scroll_before, orig_w, card) = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let w0 = v
                .flow_layout()
                .unwrap()
                .block("showcase-image")
                .unwrap()
                .body
                .image_box()
                .unwrap()
                .w;
            let b = w.frame_snapshot().elements["page.block.showcase-image.image_card"].bounds;
            (v.scroll_y, w0, b)
        })
        .unwrap()
    });
    let tap_pt = point(
        px(card.x + card.width * 0.5),
        px(card.y + card.height * 0.5),
    );
    for phase in [TouchPhase::Started, TouchPhase::Ended] {
        hw.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(1),
            phase,
            position: tap_pt,
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
        tick();
    }
    let se = app.update(|cx| {
        win.update(cx, |_, w, _| {
            let snap = w.frame_snapshot();
            assert!(
                snap.elements.contains_key("overlay.image_toolbar"),
                "mobile touch image selection must mount floating image_toolbar"
            );
            snap.elements["page.block.showcase-image.resize_se"].bounds
        })
        .unwrap()
    });
    let sx = se.x + se.width * 0.5;
    let sy = se.y + se.height * 0.5;
    for (phase, x, y) in [
        (TouchPhase::Started, sx, sy),
        (TouchPhase::Moved, sx - 20.0, sy + 6.0),
        (TouchPhase::Moved, sx - 55.0, sy + 12.0),
        (TouchPhase::Ended, sx - 55.0, sy + 12.0),
    ] {
        hw.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(2),
            phase,
            position: point(px(x), px(y)),
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
        tick();
    }
    let (scroll_after, touch_w) = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let w1 = match &v
                .page_snapshot()
                .unwrap()
                .block("showcase-image")
                .unwrap()
                .content
            {
                BlockContent::Image { width, .. } => width.unwrap(),
                other => panic!("expected image, got {other:?}"),
            };
            (v.scroll_y, w1)
        })
        .unwrap()
    });
    assert_eq!(
        scroll_before, scroll_after,
        "touch corner resize must not scroll page"
    );
    assert!(
        touch_w < f64::from(orig_w) - 40.0,
        "touch drag on resize_se must shrink image from {orig_w}, got {touch_w}"
    );

    // 2. Ultra-wide `500x5` banner preserves exact `100:1` aspect (`500x5 -> 400x4`), missing-blob
    //    `TurnIntoCardView` is a safe no-op, and BMP blob sniffs `"image/bmp"` + `"image.bmp"`.
    let (d_platform, d_app, d_win, d_hw) = open_showcase_view();
    d_hw.request_frame();
    d_app.update(|cx| {
        d_win
            .update(cx, |v, w, cx| {
                v.select_document_range(
                    DocumentSelection::caret(DocPoint::new("showcase-intro", 0)),
                    w,
                    cx,
                );
                v.dispatch_overlay(
                    OverlayEvent::InsertImageBytes {
                        bytes: encode_test_png(500, 5),
                        caption: String::new(),
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    d_platform.run_until_parked();
    d_hw.request_frame();
    d_app.update(|cx| {
        d_win
            .update(cx, |v, w, cx| {
                let banner_id = v
                    .page_snapshot()
                    .unwrap()
                    .block("showcase-note")
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| {
                        matches!(
                            n.content,
                            BlockContent::Image {
                                width: Some(500.0),
                                ..
                            }
                        )
                    })
                    .unwrap()
                    .id
                    .clone();
                v.dispatch_overlay(OverlayEvent::SelectImageBlock(banner_id.clone()), w, cx);
                v.dispatch_overlay(
                    OverlayEvent::ImageToolbarAction {
                        block_id: banner_id.clone(),
                        action: ImageToolbarAction::Align(BlockAlign::Left),
                    },
                    w,
                    cx,
                );
                v.dispatch_overlay(
                    OverlayEvent::ImageResizeStart {
                        block_id: banner_id.clone(),
                        side: super::ImageResizeSide::Right,
                        start_x: 600.0,
                    },
                    w,
                    cx,
                );
                v.root_mouse_move(
                    &MouseMoveEvent {
                        position: point(px(500.0), px(200.0)),
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Default::default(),
                    },
                    w,
                    cx,
                );
                v.root_mouse_up(
                    &MouseUpEvent {
                        button: MouseButton::Left,
                        position: point(px(500.0), px(200.0)),
                        modifiers: Default::default(),
                        click_count: 1,
                    },
                    w,
                    cx,
                );
                match &v
                    .page_snapshot()
                    .unwrap()
                    .block(&banner_id)
                    .unwrap()
                    .content
                {
                    BlockContent::Image {
                        width,
                        height,
                        source_id,
                        ..
                    } => {
                        assert_eq!((*width, *height), (Some(400.0), Some(4.0)));
                        let src = source_id.clone();
                        v.state.blobs.remove(&src);
                        v.dispatch_overlay(
                            OverlayEvent::ImageToolbarAction {
                                block_id: banner_id.clone(),
                                action: ImageToolbarAction::TurnIntoCardView,
                            },
                            w,
                            cx,
                        );
                        assert!(
                            v.page_snapshot().unwrap().block(&banner_id).is_some(),
                            "missing blob must leave affine:image intact"
                        );
                        let mut bmp_bytes = vec![0u8; 54];
                        bmp_bytes[0..2].copy_from_slice(b"BM");
                        bmp_bytes[14..18].copy_from_slice(&40u32.to_le_bytes());
                        v.state.blobs.insert(src, std::sync::Arc::new(bmp_bytes));
                        v.dispatch_overlay(
                            OverlayEvent::ImageToolbarAction {
                                block_id: banner_id.clone(),
                                action: ImageToolbarAction::TurnIntoCardView,
                            },
                            w,
                            cx,
                        );
                    }
                    other => panic!("expected banner image, got {other:?}"),
                }
                let att_id = v.block_selection()[0].clone();
                match &v.page_snapshot().unwrap().block(&att_id).unwrap().content {
                    BlockContent::Attachment {
                        name, mime_type, ..
                    } => {
                        assert_eq!(name, "image.bmp");
                        assert_eq!(mime_type, "image/bmp");
                    }
                    other => panic!("expected bmp attachment, got {other:?}"),
                }
            })
            .unwrap();
    });
}
