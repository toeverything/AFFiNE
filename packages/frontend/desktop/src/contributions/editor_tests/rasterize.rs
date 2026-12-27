use std::sync::Arc;

use blocksuite_playground_doc::schema::{BlockSpec, MindmapNodeSpec, SurfaceElementSpec};

use super::*;

fn sample_png_bytes(rgba: [u8; 4]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("encode sample png");
    bytes
}

fn resolve_rasterize(
    ui: &Ui,
    handle: &EditorHandle,
    ids: &[String],
    max_edge_px: u32,
    padding_px: u32,
    background: Option<[u8; 4]>,
) -> Result<Option<RasterizedCanvasImage>, EditorError> {
    let slot: Rc<RefCell<Option<Result<Option<RasterizedCanvasImage>, EditorError>>>> =
        Rc::new(RefCell::new(None));
    let task = ui.window(|window, cx| {
        handle.edgeless_rasterize_elements(ids, max_edge_px, padding_px, background, window, cx)
    });
    let slot_bg = slot.clone();
    ui.app(|cx| {
        cx.foreground_executor()
            .spawn(async move {
                *slot_bg.borrow_mut() = Some(task.await);
            })
            .detach();
    });
    ui.platform.run_until_parked();
    slot.borrow_mut()
        .take()
        .expect("rasterize task must resolve")
}

#[test]
fn editor_handle_edgeless_rasterize_elements_renders_and_preserves_view_state() {
    let ui = Ui::new();
    let handle = ui.handle().expect("handle of the shown document");

    // In Page mode, returns `Ok(None)` without opening any window.
    let win_before = ui.app(|cx| cx.windows().len());
    assert_eq!(
        resolve_rasterize(&ui, &handle, &["any".into()], 512, 16, None).unwrap(),
        None
    );
    assert_eq!(ui.app(|cx| cx.windows().len()), win_before);

    // Switch to Edgeless and populate Shape + Note + Mindmap.
    ui.view(|view, _, cx| view.set_mode_immediate(playground::PlaygroundMode::Edgeless, cx));
    ui.frame();

    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_surface_element(
                &sid,
                "rast-shape",
                "z0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([1200.0, 900.0, 220.0, 120.0]),
                    seed: 21,
                    filled: true,
                    text: Some("Raster Shape".into()),
                },
                2,
            )?;
            page.add_surface_element(
                &sid,
                "rast-mm-root",
                "z1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([1520.0, 900.0, 160.0, 56.0]),
                    seed: 22,
                    filled: true,
                    text: Some("Mindmap Root".into()),
                },
                3,
            )?;
            page.add_surface_element(
                &sid,
                "rast-mm-child",
                "z2",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([1780.0, 900.0, 160.0, 56.0]),
                    seed: 23,
                    filled: true,
                    text: Some("Mindmap Child".into()),
                },
                4,
            )?;
            page.add_surface_element(
                &sid,
                "rast-mindmap",
                "z3",
                SurfaceElementSpec::Mindmap {
                    seed: 24,
                    style: 1,
                    layout_type: 0,
                    children: vec![
                        (
                            "rast-mm-root".into(),
                            MindmapNodeSpec {
                                index: "a0".into(),
                                parent: None,
                                collapsed: false,
                            },
                        ),
                        (
                            "rast-mm-child".into(),
                            MindmapNodeSpec {
                                index: "a1".into(),
                                parent: Some("rast-mm-root".into()),
                                collapsed: false,
                            },
                        ),
                    ],
                },
                5,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();

    // Guard cases: empty IDs, unknown IDs, max_edge_px == 0.
    for (case, ids, max_edge) in [
        ("empty ids", vec![], 512),
        ("unknown ids", vec!["no-such-element".into()], 512),
        ("zero max edge", vec!["rast-shape".into()], 0),
    ] {
        assert_eq!(
            resolve_rasterize(&ui, &handle, &ids, max_edge, 16, None).unwrap(),
            None,
            "{case}"
        );
    }

    // Record camera, selection, inline edit, clipboard, and window count to assert zero mutation.
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["rast-shape".into()], cx))
            .unwrap()
    );
    ui.frame();
    ui.view(|view, window, cx| assert!(view.edgeless_begin_inline_edit("rast-shape", window, cx)));
    ui.frame();
    assert!(ui.has("edgeless.inline_edit"));
    ui.app(|cx| cx.write_to_clipboard(ui::ClipboardItem::new_string("sentinel-clip".into())));
    let cam_before = ui.view(|view, _, _| view.edgeless_camera());
    let sel_before = ui.app(|cx| handle.selection_snapshot(cx)).unwrap();

    // 1. Transparent background (`None`) with Shape + Mindmap container.
    let transparent = resolve_rasterize(
        &ui,
        &handle,
        &["rast-shape".into(), "rast-mindmap".into()],
        1024,
        24,
        None,
    )
    .unwrap()
    .expect("transparent raster");
    assert!(transparent.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let decoded_t = image::load_from_memory(&transparent.png_bytes)
        .expect("decode transparent png")
        .to_rgba8();
    assert_eq!(
        decoded_t.dimensions(),
        (transparent.width_px, transparent.height_px)
    );
    assert!(transparent.width_px <= 1024 && transparent.height_px <= 1024);
    assert!(u64::from(transparent.width_px) * u64::from(transparent.height_px) <= 4_194_304);
    for (cx, cy) in [
        (0, 0),
        (transparent.width_px - 1, 0),
        (0, transparent.height_px - 1),
        (transparent.width_px - 1, transparent.height_px - 1),
    ] {
        assert_eq!(
            decoded_t.get_pixel(cx, cy).0[3],
            0,
            "corner ({cx},{cy}) must be transparent"
        );
    }
    assert!(
        decoded_t.pixels().any(|p| p.0[3] > 0),
        "transparent raster must contain non-transparent element ink"
    );

    // 2. Explicit white background (`Some([255, 255, 255, 255])`).
    let white = resolve_rasterize(
        &ui,
        &handle,
        &["rast-shape".into(), "rast-mindmap".into()],
        1024,
        24,
        Some([255, 255, 255, 255]),
    )
    .unwrap()
    .expect("white raster");
    let decoded_w = image::load_from_memory(&white.png_bytes)
        .expect("decode white png")
        .to_rgba8();
    assert_eq!(decoded_w.dimensions(), (white.width_px, white.height_px));
    for (cx, cy) in [
        (0, 0),
        (white.width_px - 1, 0),
        (0, white.height_px - 1),
        (white.width_px - 1, white.height_px - 1),
    ] {
        assert_eq!(
            decoded_w.get_pixel(cx, cy).0,
            [255, 255, 255, 255],
            "corner ({cx},{cy}) must be solid white"
        );
    }
    assert!(
        decoded_w.pixels().any(|p| p.0 != [255, 255, 255, 255]),
        "white raster must contain rendered element ink"
    );

    // Optional sample dump for visual review when `RASTERIZE_SAMPLE_OUT_DIR` is set.
    if let Ok(dir) = std::env::var("RASTERIZE_SAMPLE_OUT_DIR") {
        let out = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&out);
        std::fs::write(
            out.join("rasterize-transparent.png"),
            &transparent.png_bytes,
        )
        .unwrap();
        std::fs::write(out.join("rasterize-white.png"), &white.png_bytes).unwrap();
    }

    // 3. Explicit single Mindmap child node renders ONLY that node (narrower than whole mindmap).
    let whole_mm = resolve_rasterize(&ui, &handle, &["rast-mindmap".into()], 1024, 16, None)
        .unwrap()
        .expect("whole mindmap");
    let single_node = resolve_rasterize(&ui, &handle, &["rast-mm-child".into()], 1024, 16, None)
        .unwrap()
        .expect("single mindmap node");
    assert!(
        single_node.width_px < whole_mm.width_px,
        "single mindmap node ({}) must not expand to whole mindmap ({})",
        single_node.width_px,
        whole_mm.width_px
    );

    // 4. Verify zero disturbance to camera, selection, inline edit, clipboard, and window count.
    let cam_after = ui.view(|view, _, _| view.edgeless_camera());
    assert!((cam_after.pan_x - cam_before.pan_x).abs() < 1e-4);
    assert!((cam_after.pan_y - cam_before.pan_y).abs() < 1e-4);
    assert!((cam_after.zoom - cam_before.zoom).abs() < 1e-4);
    assert_eq!(
        ui.app(|cx| handle.selection_snapshot(cx))
            .unwrap()
            .edgeless_selection,
        sel_before.edgeless_selection
    );
    assert!(ui.has("edgeless.inline_edit"));
    assert_eq!(
        ui.app(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("sentinel-clip".into())
    );
    assert_eq!(ui.app(|cx| cx.windows().len()), win_before);

    // 5. During shell render and after navigating away, returns `Err(EditorError::Stale)`.
    let render_slot: Rc<RefCell<Option<Result<Option<RasterizedCanvasImage>, EditorError>>>> =
        Rc::new(RefCell::new(None));
    let render_slot_bg = render_slot.clone();
    ui.shell(|shell, window, cx| {
        let _rendering = shell.rendering_contributions();
        let task =
            handle.edgeless_rasterize_elements(&["rast-shape".into()], 512, 16, None, window, cx);
        cx.foreground_executor()
            .spawn(async move {
                *render_slot_bg.borrow_mut() = Some(task.await);
            })
            .detach();
    });
    ui.platform.run_until_parked();
    assert!(matches!(
        render_slot.borrow_mut().take(),
        Some(Err(EditorError::Stale))
    ));
    ui.shell(|shell, _, cx| {
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    ui.frame();
    assert!(matches!(
        resolve_rasterize(&ui, &handle, &["rast-shape".into()], 512, 16, None),
        Err(EditorError::Stale)
    ));
}

#[test]
fn editor_handle_edgeless_rasterize_guards_modal_readonly_drag_and_loading_images() {
    let ui = Ui::new();
    let handle = ui.handle().expect("handle of the shown document");
    ui.view(|view, _, cx| view.set_mode_immediate(playground::PlaygroundMode::Edgeless, cx));
    ui.frame();

    let png_sel = sample_png_bytes([30, 120, 220, 255]);
    let png_other = sample_png_bytes([220, 60, 40, 255]);
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_surface_element(
                &sid,
                "guard-shape",
                "z0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([100.0, 100.0, 180.0, 100.0]),
                    seed: 31,
                    filled: true,
                    text: Some("Guard Shape".into()),
                },
                2,
            )?;
            page.add_block(
                "img-selected",
                BlockSpec::Image {
                    source_id: "blob-rast-selected".into(),
                    caption: String::new(),
                    width: 160.0,
                    height: 120.0,
                    xywh: Some(PageDocSession::format_xywh([6000.0, 6000.0, 160.0, 120.0])),
                },
                Some(&sid),
                None,
                3,
            )?;
            page.add_block(
                "img-other",
                BlockSpec::Image {
                    source_id: "blob-rast-other".into(),
                    caption: String::new(),
                    width: 160.0,
                    height: 120.0,
                    xywh: Some(PageDocSession::format_xywh([9000.0, 9000.0, 160.0, 120.0])),
                },
                Some(&sid),
                None,
                4,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();

    // 1. Ordinary read-only (locked) pane still allows rasterization.
    let (pane_id, tab_id) = ui.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        let ids = (pane.id, pane.active_tab().id);
        assert!(shell.toggle_pane_lock(ids.0, ids.1, DOC));
        cx.notify();
        ids
    });
    ui.frame();
    assert!(
        resolve_rasterize(&ui, &handle, &["guard-shape".into()], 512, 8, None)
            .expect("locked read-only pane must still allow rasterize")
            .is_some()
    );
    ui.shell(|shell, _, cx| {
        assert!(!shell.toggle_pane_lock(pane_id, tab_id, DOC));
        cx.notify();
    });
    ui.frame();

    // 2. Retained handle + blocking shell modal (Quick Search) rejects with `EditorError::Blocked`.
    ui.shell(|shell, _, cx| {
        shell.state.quick_search.open = true;
        cx.notify();
    });
    ui.frame();
    let blocked = resolve_rasterize(&ui, &handle, &["guard-shape".into()], 512, 8, None);
    assert!(
        matches!(blocked, Err(EditorError::Blocked)),
        "blocking modal must refuse rasterize with EditorError::Blocked, got {blocked:?}"
    );
    ui.shell(|shell, _, cx| {
        shell.state.quick_search.open = false;
        cx.notify();
    });
    ui.frame();

    // Add two extra image blocks for deterministic decode-wait error/preemption checks.
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(10)?;
            page.add_block(
                "img-corrupt",
                BlockSpec::Image {
                    source_id: "blob-rast-corrupt".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 80.0,
                    xywh: Some(PageDocSession::format_xywh([600.0, 100.0, 120.0, 80.0])),
                },
                Some(&sid),
                None,
                11,
            )?;
            page.add_block(
                "img-wait-modal",
                BlockSpec::Image {
                    source_id: "blob-rast-wait-modal".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 80.0,
                    xywh: Some(PageDocSession::format_xywh([760.0, 100.0, 120.0, 80.0])),
                },
                Some(&sid),
                None,
                12,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();

    // Insert fresh local image blobs without pumping the executor yet so decodes are unready.
    ui.app(|cx| {
        handle.insert_blob("blob-rast-selected".into(), Arc::new(png_sel), cx)?;
        handle.insert_blob("blob-rast-other".into(), Arc::new(png_other), cx)?;
        handle.insert_blob(
            "blob-rast-corrupt".into(),
            Arc::new(b"not-a-png".to_vec()),
            cx,
        )?;
        Ok::<_, EditorError>(())
    })
    .unwrap();

    // 3. Deterministic decode wait (0 sleep, 0 polling):
    // - `img-selected` awaits decode completion and renders cleanly;
    // - `guard-shape` succeeds immediately without waiting for unrelated `img-other`;
    // - `img-corrupt` fails header probing -> `ImageSlot::Unavailable` and settles cleanly
    //   into a rendered placeholder without hanging.
    let selected_slot: Rc<RefCell<Option<Result<Option<RasterizedCanvasImage>, EditorError>>>> =
        Rc::new(RefCell::new(None));
    let unrelated_slot: Rc<RefCell<Option<Result<Option<RasterizedCanvasImage>, EditorError>>>> =
        Rc::new(RefCell::new(None));
    let corrupt_slot: Rc<RefCell<Option<Result<Option<RasterizedCanvasImage>, EditorError>>>> =
        Rc::new(RefCell::new(None));
    let (selected_task, unrelated_task, corrupt_task) = ui.window(|window, cx| {
        (
            handle.edgeless_rasterize_elements(&["img-selected".into()], 512, 8, None, window, cx),
            handle.edgeless_rasterize_elements(&["guard-shape".into()], 512, 8, None, window, cx),
            handle.edgeless_rasterize_elements(&["img-corrupt".into()], 512, 8, None, window, cx),
        )
    });
    let selected_bg = selected_slot.clone();
    let unrelated_bg = unrelated_slot.clone();
    let corrupt_bg = corrupt_slot.clone();
    ui.app(|cx| {
        cx.foreground_executor()
            .spawn(async move {
                *selected_bg.borrow_mut() = Some(selected_task.await);
            })
            .detach();
        cx.foreground_executor()
            .spawn(async move {
                *unrelated_bg.borrow_mut() = Some(unrelated_task.await);
            })
            .detach();
        cx.foreground_executor()
            .spawn(async move {
                *corrupt_bg.borrow_mut() = Some(corrupt_task.await);
            })
            .detach();
    });
    ui.platform.run_until_parked();
    let selected = selected_slot
        .borrow_mut()
        .take()
        .expect("selected resolved");
    assert!(
        matches!(selected, Ok(Some(_))),
        "selected unready local image must deterministically await decode and succeed, got {selected:?}"
    );
    let unrelated = unrelated_slot
        .borrow_mut()
        .take()
        .expect("unrelated resolved");
    assert!(
        matches!(unrelated, Ok(Some(_))),
        "unrelated loading image must not block rasterize, got {unrelated:?}"
    );
    let corrupt = corrupt_slot.borrow_mut().take().expect("corrupt resolved");
    assert!(
        matches!(corrupt, Ok(Some(_))),
        "corrupt local image must settle to ImageSlot::Unavailable placeholder without hanging, got {corrupt:?}"
    );

    // 4. Post-await guard re-validation: insert a fresh unready blob right before starting the
    // rasterize task, then open a blocking modal while awaiting decode — post-await re-validation
    // must reject with `EditorError::Blocked` instead of rendering behind the modal.
    let png_modal = sample_png_bytes([80, 180, 40, 255]);
    ui.app(|cx| handle.insert_blob("blob-rast-wait-modal".into(), Arc::new(png_modal), cx))
        .unwrap();
    let modal_slot: Rc<RefCell<Option<Result<Option<RasterizedCanvasImage>, EditorError>>>> =
        Rc::new(RefCell::new(None));
    let modal_task = ui.window(|window, cx| {
        handle.edgeless_rasterize_elements(&["img-wait-modal".into()], 512, 8, None, window, cx)
    });
    let modal_bg = modal_slot.clone();
    ui.app(|cx| {
        cx.foreground_executor()
            .spawn(async move {
                *modal_bg.borrow_mut() = Some(modal_task.await);
            })
            .detach();
    });
    ui.shell(|shell, _, cx| {
        shell.state.quick_search.open = true;
        cx.notify();
    });
    ui.platform.run_until_parked();
    let blocked_after_wait = modal_slot.borrow_mut().take().expect("modal wait resolved");
    assert!(
        matches!(blocked_after_wait, Err(EditorError::Blocked)),
        "blocking modal opened during decode wait must fail with Blocked, got {blocked_after_wait:?}"
    );
    ui.shell(|shell, _, cx| {
        shell.state.quick_search.open = false;
        cx.notify();
    });
    ui.frame();

    // 5. Active canvas drag rejects with `Err(EditorError::DragInProgress)`.
    assert!(
        ui.app(|cx| handle.edgeless_select_and_focus(&["guard-shape".into()], cx))
            .unwrap()
    );
    ui.frame();
    let shape_center = ui.view(|view, window, _| {
        let origin = view.canvas_rect(window).0;
        view.edgeless_camera()
            .world_to_screen(point(px(190.0), px(150.0)), origin)
    });
    ui.window
        .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
            position: shape_center,
            button: ui::MouseButton::Left,
            click_count: 1,
            modifiers: ui::Modifiers::default(),
            first_mouse: false,
        }));
    ui.window
        .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(shape_center.x + px(24.0), shape_center.y + px(16.0)),
            pressed_button: Some(ui::MouseButton::Left),
            modifiers: ui::Modifiers::default(),
        }));
    ui.platform.run_until_parked();
    let during_drag = resolve_rasterize(&ui, &handle, &["guard-shape".into()], 512, 8, None);
    assert!(
        matches!(during_drag, Err(EditorError::DragInProgress)),
        "active drag must fail with DragInProgress, got {during_drag:?}"
    );
    ui.window
        .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
            position: point(shape_center.x + px(24.0), shape_center.y + px(16.0)),
            button: ui::MouseButton::Left,
            click_count: 1,
            modifiers: ui::Modifiers::default(),
        }));
    ui.platform.run_until_parked();
    ui.frame();
    assert!(
        resolve_rasterize(&ui, &handle, &["guard-shape".into()], 512, 8, None)
            .expect("after drag ends rasterize succeeds")
            .is_some()
    );
}

#[test]
fn editor_handle_edgeless_rasterize_frame_title_and_captioned_image_bounds() {
    let ui = Ui::new();
    let handle = ui.handle().expect("handle of the shown document");
    ui.view(|view, _, cx| view.set_mode_immediate(playground::PlaygroundMode::Edgeless, cx));
    ui.frame();

    let png_cap = sample_png_bytes([40, 100, 210, 255]);
    ui.app(|cx| {
        handle.insert_blob("blob-rast-cap".into(), Arc::new(png_cap), cx)?;
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_block(
                "wide-frame",
                BlockSpec::Frame {
                    title: "F".into(),
                    xywh: Some(PageDocSession::format_xywh([0.0, 0.0, 2048.0, 1024.0])),
                    presentation_index: Some("a0".into()),
                },
                Some(&sid),
                None,
                2,
            )?;
            page.add_block(
                "captioned-img",
                BlockSpec::Image {
                    source_id: "blob-rast-cap".into(),
                    caption: "Caption Bottom Check".into(),
                    width: 240.0,
                    height: 140.0,
                    xywh: Some(PageDocSession::format_xywh([0.0, 1400.0, 240.0, 140.0])),
                },
                Some(&sid),
                None,
                3,
            )?;
            page.add_block(
                "captioned-img-rot90",
                BlockSpec::Image {
                    source_id: "blob-rast-cap".into(),
                    caption: "Rotated Caption".into(),
                    width: 240.0,
                    height: 140.0,
                    xywh: Some(PageDocSession::format_xywh([400.0, 1400.0, 240.0, 140.0])),
                },
                Some(&sid),
                None,
                4,
            )?;
            page.set_block_rotate("captioned-img-rot90", 90.0, 5)?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();

    // Prime and decode the captioned image blob.
    let _ = resolve_rasterize(&ui, &handle, &["captioned-img".into()], 512, 0, None);
    ui.platform.run_until_parked();
    ui.frame();

    // 1. 2048x1024 non-nested Frame (`max_edge=512, padding=0`, zoom ~0.25):
    // top title pill scales as `1/zoom` and must NOT be clipped at the top edge.
    let frame_img = resolve_rasterize(
        &ui,
        &handle,
        &["wide-frame".into()],
        512,
        0,
        Some([255, 255, 255, 255]),
    )
    .unwrap()
    .expect("wide frame raster");
    let decoded_frame = image::load_from_memory(&frame_img.png_bytes)
        .expect("decode frame png")
        .to_rgba8();
    assert_eq!(frame_img.width_px, 512);
    assert!(
        frame_img.height_px > 268,
        "2048x1024 frame at zoom=0.25 must include full 1/zoom title pill height (>268px), got {}",
        frame_img.height_px
    );
    let title_band_ink = (0..32.min(frame_img.height_px)).any(|y| {
        (0..frame_img.width_px).any(|x| decoded_frame.get_pixel(x, y).0 != [255, 255, 255, 255])
    });
    assert!(
        title_band_ink,
        "frame title pill must render visibly in the top band without clipping"
    );

    // 2. Captioned SurfaceBlock (`padding=0`): height includes caption below the 140px image,
    // and the bottom caption region contains visible text ink.
    let cap_img = resolve_rasterize(
        &ui,
        &handle,
        &["captioned-img".into()],
        512,
        0,
        Some([255, 255, 255, 255]),
    )
    .unwrap()
    .expect("captioned image raster");
    let decoded_cap = image::load_from_memory(&cap_img.png_bytes)
        .expect("decode captioned png")
        .to_rgba8();
    assert!(
        cap_img.height_px > 144,
        "captioned image height ({}) must include caption slot below 140px image",
        cap_img.height_px
    );
    let caption_band_ink = (142..cap_img.height_px).any(|y| {
        (0..cap_img.width_px).any(|x| decoded_cap.get_pixel(x, y).0 != [255, 255, 255, 255])
    });
    assert!(
        caption_band_ink,
        "caption text must render visibly below the image without bottom clipping"
    );

    // 3. 90-degree rotated captioned SurfaceBlock (`padding=0`): rotated bounds expand width
    // beyond the 140px image thickness to include the rotated caption without clipping.
    let rot_img = resolve_rasterize(
        &ui,
        &handle,
        &["captioned-img-rot90".into()],
        512,
        0,
        Some([255, 255, 255, 255]),
    )
    .unwrap()
    .expect("rotated captioned image raster");
    let decoded_rot = image::load_from_memory(&rot_img.png_bytes)
        .expect("decode rotated captioned png")
        .to_rgba8();
    assert!(
        rot_img.width_px > 144,
        "90-deg rotated captioned image width ({}) must include rotated caption beyond 140px",
        rot_img.width_px
    );
    let rot_caption_band = (0..rot_img.width_px.saturating_sub(140)).any(|x| {
        (0..rot_img.height_px).any(|y| decoded_rot.get_pixel(x, y).0 != [255, 255, 255, 255])
    });
    assert!(
        rot_caption_band,
        "90-deg rotated caption must render visibly in the rotated caption band without clipping"
    );

    if let Ok(dir) = std::env::var("RASTERIZE_SAMPLE_OUT_DIR") {
        let out = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&out);
        std::fs::write(out.join("rasterize-frame.png"), &frame_img.png_bytes).unwrap();
        std::fs::write(out.join("rasterize-caption.png"), &cap_img.png_bytes).unwrap();
        std::fs::write(out.join("rasterize-caption-rot90.png"), &rot_img.png_bytes).unwrap();
    }
}
