//! Mobile 360x800 touch target (`>= 44x44pt`), iOS 27 root-sheet header & swipe-down dismiss,
//! slow multi-step pinch-zoom / focal-anchor / fling momentum, Android Back / Edgeless lifecycle,
//! and corrupt PDF Card-view fallback tests for `attachment_toolbar` and `CenterPeek` PDF viewer.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use crate::{
    PlaygroundMode, PlaygroundOptions,
    block_flow::{
        PdfPageCount, PdfPageProvider, PdfPreviewPage, page_geometry, register_pdf_page_provider,
        rgba_pixels_to_render_image,
    },
    overlays::{OverlayEvent, PdfViewerEvent},
};

use super::tests_pdf_viewer::{ResetPdfProvider, SizedMockPdfProvider, make_pdf_doc, open};

#[test]
fn phone_360_pdf_viewer_44pt_controls_back_edgeless_and_corrupt_fallback() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;

    let render_calls = Arc::new(AtomicUsize::new(0));
    register_pdf_page_provider(Some(Arc::new(SizedMockPdfProvider {
        page_count: 6,
        width_pt: 595.0,
        height_pt: 842.0,
        count_calls: Arc::new(AtomicUsize::new(0)),
        render_calls: render_calls.clone(),
    })));

    let phone = open(
        360,
        800,
        PlaygroundOptions {
            form_factor: crate::FormFactor::Phone,
            ..Default::default()
        },
    );
    phone.view(|v, cx| v.set_document(make_pdf_doc(false), cx));
    let _ = phone.frame();
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(OverlayEvent::SelectAttachmentBlock("b-pdf".into()), w, cx);
            })
            .unwrap();
    });
    let snap_phone_tb = phone.frame();
    let tb_viols = ui::audit_frame_snapshot(&snap_phone_tb);
    assert!(
        tb_viols.is_empty(),
        "360x800 phone attachment_toolbar audit violations: {tb_viols:#?}"
    );
    let tb_bounds = &snap_phone_tb.elements["overlay.attachment_toolbar"].bounds;
    assert!(
        tb_bounds.x >= 0.0 && tb_bounds.x + tb_bounds.width <= 360.0,
        "360x800 phone attachment_toolbar must fit horizontally within 360px: {tb_bounds:?}"
    );
    for (id, el) in &snap_phone_tb.elements {
        if id.starts_with("overlay.attachment_toolbar.") {
            assert!(
                el.bounds.width >= 44.0 && el.bounds.height >= 44.0,
                "phone attachment toolbar control {id} below 44x44pt: {:?}",
                el.bounds
            );
        }
    }

    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                        block_id: "b-pdf".into(),
                    }),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let snap_phone_sheet = phone.frame();
    let sheet_viols = ui::audit_frame_snapshot(&snap_phone_sheet);
    assert!(
        sheet_viols.is_empty(),
        "360x800 phone pdf_viewer sheet audit violations: {sheet_viols:#?}"
    );
    assert_eq!(
        snap_phone_sheet.elements["overlay.pdf_viewer.header_title"]
            .text
            .as_deref(),
        Some("PDF Preview")
    );
    assert!(
        !snap_phone_sheet
            .elements
            .contains_key("overlay.pdf_viewer.close"),
        "iOS 27 phone root sheet must omit `<` back button in header"
    );
    for id in [
        "overlay.pdf_viewer.zoom_out",
        "overlay.pdf_viewer.zoom_reset",
        "overlay.pdf_viewer.zoom_in",
        "overlay.pdf_viewer.thumbnails_toggle",
    ] {
        let b = snap_phone_sheet.elements[id].bounds;
        assert!(
            b.width >= 44.0 && b.height >= 44.0,
            "phone pdf_viewer control {id} below 44x44pt: {b:?}"
        );
    }

    // Touch pan + fling momentum inside open PDF viewer scrolls smoothly after finger release
    // and never leaks to Page behind it.
    let page_scroll_before = phone.view(|v, _| v.scroll_y);
    for (phase, y, dt_ms) in [
        (ui::TouchPhase::Started, 520.0_f32, 0_u64),
        (ui::TouchPhase::Moved, 460.0, 16),
        (ui::TouchPhase::Moved, 360.0, 16),
        (ui::TouchPhase::Moved, 220.0, 16),
        (ui::TouchPhase::Ended, 220.0, 8),
    ] {
        if dt_ms > 0 {
            phone.platform.advance_clock(Duration::from_millis(dt_ms));
        }
        phone
            .headless
            .dispatch_input(ui::PlatformInput::Touch(ui::TouchEvent {
                id: ui::TouchId(1),
                phase,
                position: ui::point(ui::px(180.0), ui::px(y)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
        let _ = phone.frame();
    }
    let scroll_at_release = phone.view(|v, _| v.pdf_viewer().unwrap().scroll_y);
    phone.platform.advance_clock(Duration::from_millis(80));
    let _ = phone.frame();
    let scroll_after_fling = phone.view(|v, _| v.pdf_viewer().unwrap().scroll_y);
    assert!(
        scroll_after_fling > scroll_at_release + 10.0,
        "inertial fling must continue scrolling after finger release: release={scroll_at_release}, after_80ms={scroll_after_fling}"
    );
    assert_eq!(
        phone.view(|v, _| v.scroll_y),
        page_scroll_before,
        "touch pan/fling inside PDF viewer must never scroll underlying page"
    );

    // 100-step slow two-finger pinch (`distance 200 -> 400 px`, 1% per step):
    // - Must NOT quantize away small increments (reaches ~200%, NOT stuck at 100%).
    // - Must debounce rasterization during active pinch (`0` mid-gesture render calls) and
    //   re-rasterize crisp tier once fingers lift (`PinchEnd`).
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(OverlayEvent::PdfViewer(PdfViewerEvent::ResetZoom), w, cx);
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::JumpToPage(1)),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let _ = phone.frame();
    // Align top of page 2 (`slot[1].y`) at `ay = 24px` inside viewer body and anchor pinch right there.
    let (anchor_x, anchor_y) = phone.view(|v, cx| {
        let geom = v.pdf_viewer_geometry();
        let mut st = v.pdf_viewer.state.clone().unwrap();
        let layout = v.pdf_viewer_layout(&geom, &st);
        let p2_top = layout.slots[1].y;
        st.scroll_y = (p2_top - 24.0).clamp(0.0, layout.max_scroll);
        v.pdf_viewer.state = Some(st);
        cx.notify();
        (geom.body_left + geom.body_w * 0.5, geom.body_top + 24.0)
    });
    let _ = phone.frame();

    let renders_before_pinch = render_calls.load(Ordering::Relaxed);
    for step in 0..=100 {
        let half_span = 100.0 + (step as f32); // distance 200 -> 400 px (2.0x)
        let phase = if step == 0 {
            ui::TouchPhase::Started
        } else {
            ui::TouchPhase::Moved
        };
        for (id, y) in [
            (ui::TouchId(20), anchor_y - half_span),
            (ui::TouchId(21), anchor_y + half_span),
        ] {
            phone
                .headless
                .dispatch_input(ui::PlatformInput::Touch(ui::TouchEvent {
                    id,
                    phase,
                    position: ui::point(ui::px(anchor_x), ui::px(y)),
                    predicted_position: None,
                    force: None,
                    timestamp_ms: None,
                }));
        }
        let _ = phone.frame();
    }
    let renders_mid_pinch = render_calls.load(Ordering::Relaxed) - renders_before_pinch;
    assert_eq!(
        renders_mid_pinch, 0,
        "mid-pinch frames must scale on GPU with 0 synchronous raster calls, got {renders_mid_pinch}"
    );
    for (id, y) in [
        (ui::TouchId(20), anchor_y - 200.0),
        (ui::TouchId(21), anchor_y + 200.0),
    ] {
        phone
            .headless
            .dispatch_input(ui::PlatformInput::Touch(ui::TouchEvent {
                id,
                phase: ui::TouchPhase::Ended,
                position: ui::point(ui::px(anchor_x), ui::px(y)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
    }
    let _ = phone.frame();
    let (pinch_zoom, p2_screen_top, cur_page_after_pinch) = phone.view(|v, _| {
        let geom = v.pdf_viewer_geometry();
        let st = v.pdf_viewer().unwrap();
        let layout = v.pdf_viewer_layout(&geom, st);
        (st.zoom, layout.slots[1].y - st.scroll_y, st.current_page)
    });
    assert!(
        (pinch_zoom - 2.0).abs() < 0.08,
        "100-step 2x slow pinch must reach ~200% without quantization loss, got {pinch_zoom}"
    );
    assert!(
        (p2_screen_top - 24.0).abs() <= 2.0 && cur_page_after_pinch == 1,
        "focal-point pinch at top of page 2 must keep page 2 top anchored at ~24px (got {p2_screen_top}, page={cur_page_after_pinch})"
    );
    assert!(
        render_calls.load(Ordering::Relaxed) > renders_before_pinch,
        "PinchEnd must trigger crisp high-tier rasterization"
    );

    // Trackpad 50-step small pinch (`delta = 0.004`) and 40-step Ctrl+Wheel (`1px`) must accumulate smoothly.
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(OverlayEvent::PdfViewer(PdfViewerEvent::ResetZoom), w, cx);
                for _ in 0..50 {
                    v.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::ZoomFactorAnchored {
                            factor: 1.004,
                            anchor_x,
                            anchor_y,
                            debounce_raster: true,
                        }),
                        w,
                        cx,
                    );
                }
            })
            .unwrap();
    });
    let trackpad_zoom = phone.view(|v, _| v.pdf_viewer().unwrap().zoom);
    assert!(
        (trackpad_zoom - 1.221).abs() < 0.02,
        "50-step 0.004 trackpad pinch must accumulate to ~1.221, got {trackpad_zoom}"
    );
    phone.platform.advance_clock(Duration::from_millis(150));
    phone.platform.run_until_parked();

    // Swipe down on the phone header (`y = 62 -> 160`, >= 72pt threshold) dismisses the sheet!
    for (phase, y) in [
        (ui::TouchPhase::Started, 62.0_f32),
        (ui::TouchPhase::Moved, 120.0),
        (ui::TouchPhase::Moved, 160.0),
        (ui::TouchPhase::Ended, 160.0),
    ] {
        phone
            .headless
            .dispatch_input(ui::PlatformInput::Touch(ui::TouchEvent {
                id: ui::TouchId(30),
                phase,
                position: ui::point(ui::px(180.0), ui::px(y)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
        let _ = phone.frame();
    }
    assert!(
        phone.view(|v, _| v.pdf_viewer().is_none()),
        "swiping down on phone header must dismiss PDF viewer sheet"
    );

    // Android Back (`handle_back`) and `set_mode(Edgeless)` also close it.
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                        block_id: "b-pdf".into(),
                    }),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let back_closed = phone
        .app
        .update(|cx| phone.window.update(cx, |v, w, cx| v.handle_back(w, cx)))
        .unwrap();
    assert!(back_closed && phone.view(|v, _| v.pdf_viewer().is_none()));

    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                        block_id: "b-pdf".into(),
                    }),
                    w,
                    cx,
                );
                v.set_mode(PlaygroundMode::Edgeless, w, cx);
            })
            .unwrap();
    });
    assert!(
        phone.view(|v, _| v.pdf_viewer().is_none()),
        "switching to PlaygroundMode::Edgeless must close CenterPeek PDF viewer"
    );

    // Corrupt PDF (`page_count == 0` -> `PdfPageCount::Invalid`) falls back to 64px Card view.
    register_pdf_page_provider(Some(Arc::new(SizedMockPdfProvider {
        page_count: 0,
        width_pt: 595.0,
        height_pt: 842.0,
        count_calls: Arc::new(AtomicUsize::new(0)),
        render_calls: Arc::new(AtomicUsize::new(0)),
    })));
    let corrupt_sess = open(1280, 800, PlaygroundOptions::default());
    corrupt_sess.view(|v, cx| v.set_document(make_pdf_doc(true), cx));
    let _ = corrupt_sess.frame();
    let corrupt_h = corrupt_sess.app.update(|cx| {
        corrupt_sess
            .window
            .update(cx, |v, w, _| {
                let col_w = page_geometry(f32::from(w.viewport_size().width)).column_width;
                v.ensure_layout(col_w, w)
                    .unwrap()
                    .block("b-pdf")
                    .unwrap()
                    .body
                    .height
            })
            .unwrap()
    });
    assert!(
        (corrupt_h - 64.0).abs() < 1.0,
        "corrupt embedded PDF must fall back to 64px Card view instead of hanging on Loading skeleton, got {corrupt_h}"
    );
}

pub(super) fn build_multi_page_valid_pdf(num_pages: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = vec![0usize];
    let mut push_obj = |body: &str| -> usize {
        offsets.push(out.len());
        let id = offsets.len() - 1;
        out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        id
    };
    push_obj("<< /Type /Catalog /Pages 2 0 R >>");
    let kids: String = (0..num_pages)
        .map(|i| format!("{} 0 R", 4 + i * 2))
        .collect::<Vec<_>>()
        .join(" ");
    push_obj(&format!(
        "<< /Type /Pages /Kids [{kids}] /Count {num_pages} >>"
    ));
    push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    for i in 0..num_pages {
        let content_id = 5 + i * 2;
        push_obj(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
        ));
        let stream = format!(
            "1 1 1 rg 0 0 595 842 re f 0.15 0.35 0.75 rg 40 720 515 60 re f \
             0.1 0.1 0.1 rg BT /F1 18 Tf 56 660 Td (Async Native Page {}) Tj ET",
            i + 1
        );
        push_obj(&format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    out
}

#[test]
fn real_native_async_provider_caps_96_mib_zero_duplicate_cache_and_reclaims_gpu_textures() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    crate::block_flow::restore_native_pdf_page_provider();

    let session = open(1280, 800, PlaygroundOptions::default());
    let mut doc = make_pdf_doc(true);
    doc.blobs
        .insert("blob-pdf".into(), Arc::new(build_multi_page_valid_pdf(16)));
    session.view(|v, cx| v.set_document(doc, cx));
    crate::block_flow::flush_native_pdf_previews();
    session.platform.run_until_parked();
    let _ = session.frame();

    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                        block_id: "b-pdf".into(),
                    }),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let _ = session.frame();
    while !crate::block_flow::native_pdf_is_idle() {
        crate::block_flow::flush_native_pdf_previews();
        session.platform.run_until_parked();
    }
    let _ = session.frame();

    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::ZoomDelta(2.0)),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let _ = session.frame();
    while !crate::block_flow::native_pdf_is_idle() {
        crate::block_flow::flush_native_pdf_previews();
        session.platform.run_until_parked();
    }
    let _ = session.frame();

    for page_idx in 0..16 {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::JumpToPage(page_idx)),
                        w,
                        cx,
                    );
                })
                .unwrap();
        });
        while !crate::block_flow::native_pdf_is_idle() {
            crate::block_flow::flush_native_pdf_previews();
            session.platform.run_until_parked();
        }
        session.platform.run_until_parked();
        let _ = session.frame();
        let (total_bytes, scope_id) =
            session.view(|v, _| (v.pdf_viewer.total_page_bytes, v.pdf_viewer.scope_id));
        assert!(
            total_bytes <= 96 * 1024 * 1024,
            "viewer page cache exceeded 96 MiB at page {page_idx}: {total_bytes}"
        );
        assert!(
            crate::block_flow::native_pdf_staged_bytes()
                <= crate::block_flow::MAX_SINGLE_PDF_PAGE_RGBA_BYTES,
            "global native staging mailbox must never exceed 32 MiB across concurrent views"
        );
        assert_eq!(
            crate::block_flow::native_pdf_staged_bytes_for_scope(scope_id),
            0,
            "native provider must retain 0 duplicate staged bytes for view once consumed"
        );
    }

    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(OverlayEvent::PdfViewer(PdfViewerEvent::Close), w, cx);
            })
            .unwrap();
    });
    crate::block_flow::flush_native_pdf_previews();
    session.platform.run_until_parked();
    let (bytes_on_close, pending_before_drain) = session.view(|v, _| {
        (
            v.pdf_viewer.total_page_bytes,
            v.images.pending_dropped_count(),
        )
    });
    assert_eq!(bytes_on_close, 0);
    assert!(
        pending_before_drain > 0,
        "closing viewer must queue retired high-DPI page textures for window.drop_image"
    );
    let _ = session.frame();
    let _ = session.frame();
    assert_eq!(
        session.view(|v, _| v.images.pending_dropped_count()),
        0,
        "retired viewer GPU textures must drain to 0 across frame boundary"
    );
}

#[test]
fn large_square_pages_at_300_zoom_strictly_stay_under_96_mib_cap() {
    struct LargeSquarePdfProvider;
    impl PdfPageProvider for LargeSquarePdfProvider {
        fn page_count(&self, _cache_key: &str, _bytes: &[u8]) -> PdfPageCount {
            PdfPageCount::Ready(2)
        }
        fn page_dimensions(&self, _cache_key: &str, _bytes: &[u8]) -> Option<Vec<(f32, f32)>> {
            Some(vec![(1200.0, 1200.0), (1200.0, 1200.0)])
        }
        fn render_pdf_page(
            &self,
            _cache_key: &str,
            _bytes: &[u8],
            page_index: usize,
            scale: f32,
        ) -> Option<PdfPreviewPage> {
            let side = ((1200.0 * scale).round() as u32).clamp(64, 4096);
            let image = rgba_pixels_to_render_image(
                side,
                side,
                &vec![200u8; (side as usize) * (side as usize) * 4],
            )?;
            Some(PdfPreviewPage {
                page_index,
                page_count: 2,
                image,
                width_pt: 1200.0,
                height_pt: 1200.0,
            })
        }
    }

    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    register_pdf_page_provider(Some(Arc::new(LargeSquarePdfProvider)));

    let session = open(1280, 900, PlaygroundOptions::default());
    session.view(|v, cx| v.set_document(make_pdf_doc(false), cx));
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                        block_id: "b-pdf".into(),
                    }),
                    w,
                    cx,
                );
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::ZoomDelta(2.0)),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let _ = session.frame();
    let total_bytes = session.view(|v, _| v.pdf_viewer.total_page_bytes);
    assert!(
        total_bytes <= 96 * 1024 * 1024,
        "two 1200x1200pt (64 MiB @ 3.5x) pages at 300% must stay <= 96 MiB, got {total_bytes}"
    );
}
