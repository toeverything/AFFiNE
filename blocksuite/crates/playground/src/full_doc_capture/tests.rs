use ui::AppContext;

use crate::{
    PlaygroundMode, PlaygroundOptions, PlaygroundView,
    tests::{Session, open},
};

use super::{
    CaptureError, PaperSize,
    render::{
        Content, capture_dimensions, capture_dimensions_with_scale, prepare_capture, render_bands,
        sanitize_scale_factor,
    },
};

fn capture(session: &Session) -> Result<super::DocumentCapture, CaptureError> {
    session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_rgba(&editor, window, cx)
        })
        .unwrap()
    })
}

#[test]
fn full_page_capture_renders_text_across_bands_and_preserves_scroll() {
    let session = open(960, 300, PlaygroundOptions::default());
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.select_document_range(
                    crate::editor_session::DocumentSelection::caret(
                        crate::editor_session::DocPoint::new("showcase-intro", 4),
                    ),
                    window,
                    cx,
                );
                view.scroll_y = 125.0;
            })
            .unwrap();
    });
    let before = session.view(|view, _| (view.scroll_offset(), view.editor.selection.clone()));
    let capture = capture(&session).unwrap();
    let image = capture.rgba();
    assert!(image.height() > 600 && image.width() == 960);
    let bg = *image.get_pixel(0, 0);
    let has_ink = |from, to| {
        (from..to).any(|y| (50..image.width() - 50).any(|x| *image.get_pixel(x, y) != bg))
    };
    assert!(has_ink(0, 250));
    assert!(has_ink(image.height() / 2, image.height()));
    let row_bytes = image.width() as usize * 4;
    let second_band = 512 * row_bytes;
    assert_ne!(
        &image.as_raw()[..64 * row_bytes],
        &image.as_raw()[second_band..second_band + 64 * row_bytes],
    );
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, _| {
                assert!(view.editor_input_is_focused(window));
                assert_eq!(view.scroll_offset(), before.0);
                assert_eq!(view.editor.selection, before.1);
            })
            .unwrap();
    });
    for paper in [PaperSize::A4, PaperSize::Letter] {
        let bands = capture.page_bands(paper).collect::<Vec<_>>();
        assert_eq!(
            bands.iter().map(|(rows, _)| rows).sum::<u32>(),
            image.height()
        );
        assert_eq!(
            bands.iter().map(|(_, bytes)| bytes.len()).sum::<usize>(),
            image.as_raw().len(),
        );
    }
    assert_eq!(&capture.encode_png().unwrap()[..8], b"\x89PNG\r\n\x1a\n");
}

#[test]
fn full_edgeless_capture_renders_beyond_viewport_without_moving_camera() {
    let session = open(
        320,
        240,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    session.view(|view, cx| view.set_edgeless_camera(5000.0, 5000.0, 1.75, cx));
    let before = session.view(|view, _| view.edgeless.camera);
    let capture = capture(&session).unwrap();
    let image = capture.rgba();
    assert!(image.width() > 320 && image.height() > 240);
    let bg = *image.get_pixel(0, 0);
    assert!(
        image
            .enumerate_pixels()
            .any(|(x, y, pixel)| x > 1024 && y > 512 && *pixel != bg)
    );
    let after = session.view(|view, _| view.edgeless.camera);
    assert_eq!(
        (after.pan_x, after.pan_y, after.zoom),
        (before.pan_x, before.pan_y, before.zoom)
    );
}

#[test]
fn capture_limit_checks_rounded_area_before_allocation() {
    assert_eq!(
        capture_dimensions(8_000.0, 8_000.0).unwrap(),
        (8_000, 8_000)
    );
    for (width, height) in [(8_000.0, 8_000.5), (f32::INFINITY, 1.0), (0.0, 1.0)] {
        assert!(matches!(
            capture_dimensions(width, height),
            Err(CaptureError::CaptureLimitExceeded)
        ));
    }
}

#[test]
fn full_edgeless_capture_rejects_oversized_bounds_before_opening_a_window() {
    let session = open(
        320,
        240,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    session.view(|view, _| {
        view.page_mut()
            .unwrap()
            .set_block_prop(
                "showcase-frame",
                "prop:xywh",
                y_octo::SessionValue::Any(y_octo::Any::String("[0,0,9000,9000]".into())),
                1_000,
            )
            .unwrap();
        view.refresh_document();
    });
    assert!(matches!(
        capture(&session),
        Err(CaptureError::CaptureLimitExceeded)
    ));
}

#[test]
fn full_edgeless_capture_rejects_a_live_pointer_drag_until_release() {
    use blocksuite_playground_doc::schema::SurfaceElementSpec;
    use ui::{
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
        px,
    };

    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    session.view(|view, cx| {
        view.page_mut()
            .unwrap()
            .add_surface_element(
                "showcase-surface",
                "capture-drag",
                "aZ",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[900,-190,150,90]".into(),
                    seed: 71,
                    filled: true,
                    text: None,
                },
                800,
            )
            .unwrap();
        view.refresh_document();
        view.set_edgeless_camera(0.0, -260.0, 1.0, cx);
        view.scroll_y = 84.0;
    });
    session.frame();
    let start = point(px(975.0), px(115.0 + crate::TOPBAR_HEIGHT));
    let end = start + point(px(98.0), px(45.0));
    let dispatch = |event| {
        session.app.update(|cx| {
            cx.update_window(session.window.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
        });
    };
    dispatch(PlatformInput::MouseDown(MouseDownEvent {
        position: start,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: Modifiers::default(),
        first_mouse: false,
    }));
    dispatch(PlatformInput::MouseMove(MouseMoveEvent {
        position: end,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    }));
    session.view(|view, cx| {
        assert!(!cx.has_active_drag());
        assert!(matches!(
            view.edgeless.authoring.gesture,
            Some(crate::edgeless::EdgelessGesture::DragSelection { start_world, current_world, .. })
                if start_world != current_world
        ));
    });
    assert!(matches!(
        capture(&session),
        Err(CaptureError::DragInProgress)
    ));

    dispatch(PlatformInput::MouseUp(MouseUpEvent {
        position: end,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: Modifiers::default(),
    }));
    session.frame();
    let state = || {
        session.view(|view, _| {
            assert!(view.edgeless.authoring.gesture.is_none());
            let item = view
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == "capture-drag")
                .unwrap();
            assert!(item.rect.x > 900.0 && item.rect.y > -190.0);
            let camera = view.edgeless.camera;
            (
                (camera.pan_x, camera.pan_y, camera.zoom),
                view.edgeless_selection().clone(),
                view.scroll_offset(),
            )
        })
    };
    let before = state();
    assert!(before.1.contains("capture-drag"));
    assert!(capture(&session).is_ok());
    assert_eq!(state(), before);
}

fn capture_png(session: &Session) -> Result<Vec<u8>, CaptureError> {
    session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_png(&editor, window, cx)
        })
        .unwrap()
    })
}

fn assert_png_matches_rgba(
    app: &ui::ApplicationHandle,
    window: ui::WindowHandle<PlaygroundView>,
) -> (u32, u32) {
    let rgba = app.update(|cx| {
        let editor = window.entity(cx).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_rgba(&editor, window, cx)
        })
        .unwrap()
        .unwrap()
    });
    let png = app.update(|cx| {
        let editor = window.entity(cx).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_png(&editor, window, cx)
        })
        .unwrap()
        .unwrap()
    });
    let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .unwrap()
        .into_rgba8();
    assert_eq!(decoded.dimensions(), rgba.rgba().dimensions());
    assert_eq!(decoded.as_raw(), rgba.rgba().as_raw());
    decoded.dimensions()
}

fn append_paragraphs(session: &Session, count: usize) {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    session.view(|view, _| {
        let page = view.page_mut().unwrap();
        for index in 0..count {
            page.add_block(
                &format!("stream-p-{index}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!(
                        "Paragraph {index}: streaming PNG band verification sample text."
                    ),
                },
                Some("showcase-note"),
                None,
                10_000 + index as u64,
            )
            .unwrap();
        }
        view.refresh_document();
    });
}

#[test]
fn streaming_png_matches_rgba_across_long_page_edgeless_and_dpi() {
    use std::{cell::RefCell, rc::Rc};
    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
        px, size,
    };

    let long_page = open(640, 300, PlaygroundOptions::default());
    append_paragraphs(&long_page, 500);
    let (width, height) = assert_png_matches_rgba(&long_page.app, long_page.window);
    assert_eq!(width, 640);
    assert!(height > 10_000);
    assert_eq!(&capture_png(&long_page).unwrap()[..8], b"\x89PNG\r\n\x1a\n");

    let edgeless = open(
        320,
        240,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let (canvas_w, canvas_h) = assert_png_matches_rgba(&edgeless.app, edgeless.window);
    assert!(canvas_w > 1024 && canvas_h > 512);

    for scale_factor in [1.0_f32, 1.25, 1.5, 2.0] {
        let platform = HeadlessPlatform::new(640, 300, scale_factor);
        let handle_cell: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let app = Application::with_platform(platform).run_embedded(move |cx| {
            crate::theme::register_bundled_fonts(cx).unwrap();
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(640.0), px(300.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| PlaygroundView::with_options(PlaygroundOptions::default(), cx))
                    },
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(window);
        });
        let window = handle_cell.borrow_mut().take().unwrap();
        let (w, h) = assert_png_matches_rgba(&app, window);
        assert_eq!(w, 640);
        assert!(h > 600);
    }
}

#[test]
fn scale_factor_clamps_invalid_and_extreme_values_and_64mp_cap() {
    for (input, expected) in [
        (0.0_f32, 1.0_f32),
        (-1.0, 1.0),
        (0.5, 1.0),
        (f32::NAN, 1.0),
        (f32::INFINITY, 1.0),
        (f32::NEG_INFINITY, 1.0),
        (1.0, 1.0),
        (2.0, 2.0),
        (2.625, 2.625),
        (3.0, 3.0),
        (10.0, 3.0),
    ] {
        assert_eq!(sanitize_scale_factor(input), expected, "input={input}");
    }

    assert_eq!(
        capture_dimensions_with_scale(390.0, 844.0, 2.0).unwrap(),
        ((780, 1688), 2.0)
    );
    assert_eq!(
        capture_dimensions_with_scale(390.0, 844.0, 3.0).unwrap(),
        ((1170, 2532), 3.0)
    );
    for invalid_scale in [0.0_f32, -1.0, f32::NAN] {
        assert_eq!(
            capture_dimensions_with_scale(390.0, 844.0, invalid_scale).unwrap(),
            ((390, 844), 1.0)
        );
    }
    assert_eq!(
        capture_dimensions_with_scale(390.0, 844.0, 10.0).unwrap(),
        ((1170, 2532), 3.0)
    );

    for (w, h, scale) in [
        (4_000.0_f32, 4_000.0_f32, 3.0_f32),
        (3_000.0, 3_000.0, 3.0),
        (390.0, 60_000.0, 3.0),
        (8_000.0, 8_000.0, 3.0),
    ] {
        let ((pw, ph), effective) = capture_dimensions_with_scale(w, h, scale).unwrap();
        assert!(
            u64::from(pw) * u64::from(ph) <= 64_000_000,
            "{w}x{h}@{scale} -> {pw}x{ph} exceeded 64 MP"
        );
        assert!((1.0..=3.0).contains(&effective));
        assert!(pw >= w.ceil() as u32 && ph >= h.ceil() as u32);
    }

    for (w, h, scale) in [(9_000.0_f32, 9_000.0_f32, 3.0_f32), (8_000.0, 8_000.5, 2.0)] {
        assert!(matches!(
            capture_dimensions_with_scale(w, h, scale),
            Err(CaptureError::CaptureLimitExceeded)
        ));
    }
}

struct ScaledSession {
    app: ui::ApplicationHandle,
    window: ui::WindowHandle<PlaygroundView>,
}

fn open_scaled(
    width: u32,
    height: u32,
    scale_factor: f32,
    options: PlaygroundOptions,
) -> ScaledSession {
    use std::cell::RefCell;
    use std::rc::Rc;
    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
        px, size,
    };

    let platform = HeadlessPlatform::new(width, height, scale_factor);
    let handle_cell: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let app = Application::with_platform(platform).run_embedded(move |cx| {
        crate::theme::register_bundled_fonts(cx).unwrap();
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| PlaygroundView::with_options(options, cx)),
            )
            .unwrap();
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle_cell.borrow_mut().take().unwrap();
    ScaledSession { app, window }
}

fn append_scaled_paragraphs(session: &ScaledSession, count: usize) {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, _, _| {
                let page = view.page_mut().unwrap();
                for index in 0..count {
                    page.add_block(
                        &format!("stream-p-{index}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!(
                                "Paragraph {index}: streaming PNG band verification sample text."
                            ),
                        },
                        Some("showcase-note"),
                        None,
                        10_000 + index as u64,
                    )
                    .unwrap();
                }
                view.refresh_document();
            })
            .unwrap();
    });
}

fn capture_with_scale(
    session: &ScaledSession,
    scale_factor: f32,
) -> Result<super::DocumentCapture, CaptureError> {
    session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_rgba_with_scale(&editor, window, scale_factor, cx)
        })
        .unwrap()
    })
}

fn capture_png_with_scale(
    session: &ScaledSession,
    scale_factor: f32,
) -> Result<Vec<u8>, CaptureError> {
    session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_png_with_scale(&editor, window, scale_factor, cx)
        })
        .unwrap()
    })
}

#[test]
fn high_dpi_capture_scales_physical_pixels_sharply_across_bands_and_modes() {
    let page_1x = open_scaled(640, 300, 1.0, PlaygroundOptions::default());
    append_scaled_paragraphs(&page_1x, 40);
    let rgba_1x = capture_with_scale(&page_1x, 1.0).unwrap().into_rgba();
    assert_eq!(rgba_1x.width(), 640);
    assert!(rgba_1x.height() > 1200);

    for scale in [2.0_f32, 3.0] {
        let page = open_scaled(640, 300, scale, PlaygroundOptions::default());
        append_scaled_paragraphs(&page, 40);
        let rgba = capture_with_scale(&page, scale).unwrap().into_rgba();
        let png = capture_png_with_scale(&page, scale).unwrap();
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), rgba.dimensions());
        assert_eq!(decoded.as_raw(), rgba.as_raw());

        let s = scale as u32;
        assert_eq!(rgba.width(), 640 * s);
        assert!(
            rgba.height() >= rgba_1x.height() * s - s && rgba.height() <= rgba_1x.height() * s + s,
            "unexpected height {} vs 1x {} at {scale}x",
            rgba.height(),
            rgba_1x.height()
        );
        let bg = *rgba.get_pixel(0, 0);
        let band_seam = 512 * s;
        assert!(
            (0..band_seam)
                .any(|y| (50 * s..rgba.width() - 50 * s).any(|x| *rgba.get_pixel(x, y) != bg)),
            "missing ink in first band at {scale}x"
        );
        assert!(
            (band_seam..rgba.height())
                .any(|y| (50 * s..rgba.width() - 50 * s).any(|x| *rgba.get_pixel(x, y) != bg)),
            "missing ink in second band at {scale}x"
        );
        // Verify no solid black seam line at the band boundary.
        assert!(
            (0..rgba.width()).any(|x| *rgba.get_pixel(x, band_seam) == bg),
            "unexpected full-width seam at row {band_seam}"
        );
        // Verify native rasterization differs from upscaling the 1x raster.
        let upscaled_1x = image::imageops::resize(
            &rgba_1x,
            rgba.width(),
            rgba.height(),
            image::imageops::FilterType::Triangle,
        );
        assert_ne!(rgba.as_raw(), upscaled_1x.as_raw());
    }

    // Clamping abnormal scale factors through the full PNG path.
    let clamped_session = open_scaled(640, 300, 2.0, PlaygroundOptions::default());
    for (input, expected_width) in [
        (0.0_f32, 640_u32),
        (-1.0, 640),
        (f32::NAN, 640),
        (10.0, 1920),
    ] {
        let png = capture_png_with_scale(&clamped_session, input).unwrap();
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.width(), expected_width, "scale={input}");
    }

    // Edgeless 2x capture doubles dimensions over 1x without clipping.
    let edgeless_1x = open_scaled(
        320,
        240,
        1.0,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let e1 = capture_with_scale(&edgeless_1x, 1.0).unwrap().into_rgba();
    let edgeless_2x = open_scaled(
        320,
        240,
        2.0,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let e2_rgba = capture_with_scale(&edgeless_2x, 2.0).unwrap().into_rgba();
    let e2_png = capture_png_with_scale(&edgeless_2x, 2.0).unwrap();
    let e2_decoded = image::load_from_memory_with_format(&e2_png, image::ImageFormat::Png)
        .unwrap()
        .into_rgba8();
    assert_eq!(e2_decoded.dimensions(), e2_rgba.dimensions());
    assert_eq!(e2_decoded.as_raw(), e2_rgba.as_raw());
    assert_eq!(e2_rgba.width(), e1.width() * 2);
    assert_eq!(e2_rgba.height(), e1.height() * 2);
}

#[test]
fn edgeless_capture_bands_keep_the_preview_revisions_of_their_preparation() {
    let _guard = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let session = open_scaled(
        320,
        240,
        2.0,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let still = capture_with_scale(&session, 2.0).unwrap().into_rgba();
    // Another view's preview result lands between two bands of one capture.
    let moved = session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            let (content, (width, height), scale) =
                prepare_capture(&editor, window, 2.0, cx).unwrap();
            let mut pixels = Vec::new();
            render_bands(
                &editor,
                window,
                cx,
                content,
                (width, height),
                scale,
                |_y, _band_height, band| {
                    pixels.extend_from_slice(band);
                    crate::block_flow::bump_preview_revision();
                    Ok(())
                },
            )
            .unwrap();
            image::RgbaImage::from_raw(width, height, pixels).unwrap()
        })
        .unwrap()
    });
    assert_eq!(moved.dimensions(), still.dimensions());
    assert!(
        moved.height() > 1024,
        "the capture must span more than one band"
    );
    assert!(
        moved.as_raw() == still.as_raw(),
        "a preview revision change between bands changed the captured pixels"
    );
    let repeat = capture_with_scale(&session, 2.0).unwrap().into_rgba();
    assert_eq!(repeat.dimensions(), still.dimensions());
    assert!(
        repeat.as_raw() == still.as_raw(),
        "a second capture must keep an independent canvas state"
    );
}

#[test]
fn edgeless_capture_bands_keep_the_utc_offset_of_their_preparation() {
    let offset = std::rc::Rc::new(std::cell::Cell::new(480));
    let calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let session = open_scaled(
        320,
        240,
        2.0,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let clock_offset = std::rc::Rc::clone(&offset);
    let clock_calls = std::rc::Rc::clone(&calls);
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, _, _| {
                view.set_calendar_clock(Some(std::rc::Rc::new(move || {
                    clock_calls.set(clock_calls.get() + 1);
                    (1_795_710_600_000, clock_offset.get())
                })));
            })
            .unwrap();
    });
    let still = capture_with_scale(&session, 2.0).unwrap().into_rgba();
    calls.set(0);
    let moved = session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            let (content, (width, height), scale) =
                prepare_capture(&editor, window, 2.0, cx).unwrap();
            assert_eq!(
                calls.get(),
                1,
                "prepare_capture must sample local_calendar_clock once"
            );
            assert!(
                matches!(
                    content,
                    Content::Canvas {
                        utc_offset_minutes: 480,
                        ..
                    }
                ),
                "canvas capture must freeze the preparation utc_offset_minutes"
            );
            let mut pixels = Vec::new();
            render_bands(
                &editor,
                window,
                cx,
                content,
                (width, height),
                scale,
                |_y, _band_height, band| {
                    pixels.extend_from_slice(band);
                    offset.set(-300);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(
                calls.get(),
                1,
                "render_bands must reuse frozen utc_offset_minutes without re-reading clock"
            );
            let (next_content, _, _) = prepare_capture(&editor, window, 2.0, cx).unwrap();
            assert!(
                matches!(
                    next_content,
                    Content::Canvas {
                        utc_offset_minutes: -300,
                        ..
                    }
                ),
                "a subsequent capture must pick up the updated utc_offset_minutes"
            );
            assert_eq!(calls.get(), 2);
            image::RgbaImage::from_raw(width, height, pixels).unwrap()
        })
        .unwrap()
    });
    assert_eq!(moved.dimensions(), still.dimensions());
    assert!(
        moved.height() > 1024,
        "the capture must span more than one band"
    );
    assert!(
        moved.as_raw() == still.as_raw(),
        "a UTC offset change between bands changed the captured pixels"
    );
}
