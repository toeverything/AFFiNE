//! Fast 150-page scroll queue pruning, `<= 32 MiB` pre-consumption mailbox cap on oversized pages
//! (native + Web Worker 2x2 downsample), and multi-view staging mailbox / `set_mode` GPU texture
//! isolation tests for `CenterPeek` PDF viewer.

use std::sync::Arc;

use crate::{
    PlaygroundMode, PlaygroundOptions,
    block_flow::{PdfPreviewPage, rgba_pixels_to_render_image},
    overlays::{OverlayEvent, PdfViewerEvent},
};

use super::{
    tests_pdf_viewer::{ResetPdfProvider, make_pdf_doc, open},
    tests_pdf_viewer_mobile::build_multi_page_valid_pdf,
};

fn build_custom_box_valid_pdf(num_pages: usize, width_pt: u32, height_pt: u32) -> Vec<u8> {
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
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width_pt} {height_pt}] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
        ));
        let stream = format!(
            "1 1 1 rg 0 0 {width_pt} {height_pt} re f 0.15 0.35 0.75 rg 40 {} {} 60 re f \
             0.1 0.1 0.1 rg BT /F1 18 Tf 56 {} Td (Page {}) Tj ET",
            height_pt.saturating_sub(120),
            width_pt.saturating_sub(80),
            height_pt.saturating_sub(180),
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
fn fast_15_step_scroll_across_150_pages_renders_stopped_page_without_queue_starvation() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    crate::block_flow::restore_native_pdf_page_provider();

    let session = open(1280, 800, PlaygroundOptions::default());
    let mut doc = make_pdf_doc(true);
    doc.blobs
        .insert("blob-pdf".into(), Arc::new(build_multi_page_valid_pdf(150)));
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

    // 15 rapid scroll steps landing past page 130 without waiting between steps:
    let max_scroll = session.view(|v, _| {
        let geom = v.pdf_viewer_geometry();
        let st = v.pdf_viewer().unwrap();
        v.pdf_viewer_layout(&geom, st).max_scroll
    });
    let renders_before = crate::block_flow::native_pdf_completed_renders();
    let step_dy = (max_scroll * 0.90) / 15.0;
    for _ in 0..15 {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::Scroll {
                            delta_x: 0.0,
                            delta_y: step_dy,
                        }),
                        w,
                        cx,
                    );
                })
                .unwrap();
        });
    }
    crate::block_flow::flush_native_pdf_previews();
    let renders_delta = crate::block_flow::native_pdf_completed_renders() - renders_before;
    assert!(
        renders_delta <= 8,
        "scrolled-past intermediate pages must be pruned instead of rendered FIFO, got {renders_delta} renders"
    );
    session.platform.run_until_parked();
    let _ = session.frame();
    let (stopped_page, has_rendered) = session.view(|v, _| {
        let st = v.pdf_viewer().unwrap();
        let (tier, _) = super::view_pdf_viewer::cache_tier_for_test(st.zoom);
        (
            st.current_page,
            v.pdf_viewer
                .pages
                .keys()
                .any(|(idx, t)| *idx == st.current_page && *t == tier),
        )
    });
    assert!(
        stopped_page >= 130,
        "15-step scroll must land at page >= 130, got {stopped_page}"
    );
    assert!(
        has_rendered,
        "stopped page {stopped_page} must render immediately without hanging on Loading"
    );
}

#[test]
fn oversized_square_page_enforces_32_mib_pre_consumption_and_multi_view_mailbox_isolation() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    crate::block_flow::restore_native_pdf_page_provider();

    // 1) Pre-consumption 32 MiB cap on real NativePdfPageProvider (1200x1200 pt @ 300% zoom)
    //    AND Wasm 2x2 downsample + PdfStagingMailbox helper:
    let session = open(1280, 900, PlaygroundOptions::default());
    let mut big_doc = make_pdf_doc(false);
    big_doc.blobs.insert(
        "blob-pdf".into(),
        Arc::new(build_custom_box_valid_pdf(2, 1200, 1200)),
    );
    session.view(|v, cx| v.set_document(big_doc, cx));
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
    crate::block_flow::flush_native_pdf_previews();
    // Inspect staged bytes BEFORE `run_until_parked()` consumes the mailbox!
    let scope_id = session.view(|v, _| v.pdf_viewer.scope_id);
    let pre_consume_staged = crate::block_flow::native_pdf_staged_bytes_for_scope(scope_id);
    assert!(
        pre_consume_staged > 0 && pre_consume_staged <= 32 * 1024 * 1024,
        "pre-consumption native mailbox must stay > 0 and <= 32 MiB on 1200x1200pt @ 300%, got {pre_consume_staged}"
    );
    assert!(crate::block_flow::native_pdf_staged_bytes() <= 32 * 1024 * 1024);
    session.platform.run_until_parked();
    while !crate::block_flow::native_pdf_is_idle() {
        crate::block_flow::flush_native_pdf_previews();
        session.platform.run_until_parked();
    }
    let _ = session.frame();
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes_for_scope(scope_id),
        0
    );
    assert!(
        session.view(|v, _| v.pdf_viewer.pages.keys().any(|(idx, _)| *idx == 0)),
        "current oversized page must be Ready in viewer cache with 0 re-submission loops"
    );

    // Wasm `downsample_rgba_2x_until_cap` + `PdfStagingMailbox` pre-consumption <= 32 MiB check:
    let raw_64m = vec![180u8; 4096 * 4096 * 4];
    let (dw, dh, downsampled) = crate::block_flow::downsample_rgba_2x_until_cap(
        4096,
        4096,
        &raw_64m,
        crate::block_flow::MAX_SINGLE_PDF_PAGE_RGBA_BYTES,
    );
    assert_eq!((dw, dh), (2048, 2048));
    assert!(downsampled.len() <= 32 * 1024 * 1024);
    let mut wasm_mb: crate::block_flow::PdfStagingMailbox<(&str, usize, u32)> =
        crate::block_flow::PdfStagingMailbox::default();
    let img = rgba_pixels_to_render_image(dw, dh, &downsampled).unwrap();
    assert!(wasm_mb.stage_ready(
        ("k", 0, 3.5_f32.to_bits()),
        PdfPreviewPage {
            page_index: 0,
            page_count: 1,
            image: img,
            width_pt: 1200.0,
            height_pt: 1200.0,
        },
        downsampled.len(),
    ));
    assert!(wasm_mb.total_bytes() <= 32 * 1024 * 1024);

    // 2) Multi-view mailbox isolation + `set_mode` Page -> Edgeless -> Page texture preservation:
    let view_a = open(800, 600, PlaygroundOptions::default());
    let view_b = open(800, 600, PlaygroundOptions::default());
    let pdf_arc = Arc::new(build_multi_page_valid_pdf(2));
    let mut doc_a = make_pdf_doc(true);
    doc_a.blobs.insert("blob-pdf".into(), Arc::clone(&pdf_arc));
    let mut doc_b = make_pdf_doc(true);
    doc_b.blobs.insert("blob-pdf".into(), pdf_arc);

    view_a.view(|v, cx| v.set_document(doc_a, cx));
    crate::block_flow::flush_native_pdf_previews();
    // Before view_a pumps `run_until_parked`, view_b calls `set_document`, opens & closes viewer,
    // and switches modes — MUST NOT wipe view_a's unconsumed staged preview!
    view_b.view(|v, cx| v.set_document(doc_b, cx));
    view_b.app.update(|cx| {
        view_b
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
                v.set_mode(PlaygroundMode::Page, w, cx);
            })
            .unwrap();
    });
    view_a.platform.run_until_parked();
    let _ = view_a.frame();
    assert!(
        view_a.view(|v, _| v.pdf_previews.contains_key("b-pdf")),
        "View B closing viewer / switching modes must never wipe View A's staged PDF preview"
    );

    // Also verify opening viewer on view_a then `set_mode(Edgeless)` -> `set_mode(Page)` preserves
    // `view_a.pdf_previews["b-pdf"]` without retiring its shared ImageId!
    let embed_img_id = view_a.view(|v, _| v.pdf_previews["b-pdf"].image.id);
    view_a.app.update(|cx| {
        view_a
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
                v.set_mode(PlaygroundMode::Page, w, cx);
            })
            .unwrap();
    });
    assert_eq!(
        view_a.view(|v, _| (
            v.pdf_previews["b-pdf"].image.id,
            v.images.pending_dropped_count()
        )),
        (embed_img_id, 0),
        "switching Page -> Edgeless -> Page must preserve live embedded PDF preview texture"
    );
    let scope_a = view_a.view(|v, _| v.pdf_viewer.scope_id);
    let scope_b = view_b.view(|v, _| v.pdf_viewer.scope_id);
    crate::block_flow::flush_native_pdf_previews();
    view_b.platform.run_until_parked();
    let _ = view_b.frame();
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes_for_scope(scope_b),
        0,
        "closing viewer / switching modes on live view_b must leave 0 orphaned viewer bytes in staging"
    );
    drop(view_a);
    drop(view_b);
    crate::block_flow::flush_native_pdf_previews();
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes_for_scope(scope_a),
        0,
        "dropping view_a while jobs were active must leave 0 staged bytes for scope_a"
    );
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes_for_scope(scope_b),
        0,
        "dropping view_b while jobs were active must leave 0 staged bytes for scope_b"
    );
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes(),
        0,
        "all views closed/dropped must leave 0 global staged bytes"
    );
}

#[test]
fn giant_mediabox_clamp_view_drop_and_oversized_embedded_preview_close_preserve_exact_job() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    crate::block_flow::restore_native_pdf_page_provider();

    // 1) Giant `/MediaBox` (`20000x20000 pt` & `12000x12000 pt`) never panics and stays <= 32 MiB:
    for &(w_pt, h_pt, req) in &[
        (20_000.0_f32, 20_000.0_f32, 3.5_f32),
        (12_000.0_f32, 12_000.0_f32, 3.5_f32),
        (50_000.0_f32, 30_000.0_f32, 1.5_f32),
    ] {
        let s = crate::block_flow::clamp_pdf_raster_scale(w_pt, h_pt, req);
        assert!(s > 0.0 && s.is_finite());
        let w_px = (w_pt * s).ceil() as usize;
        let h_px = (h_pt * s).ceil() as usize;
        assert!(w_px <= 4096 && h_px <= 4096);
        assert!(
            w_px * h_px * 4 <= crate::block_flow::MAX_SINGLE_PDF_PAGE_RGBA_BYTES,
            "clamped {w_pt}x{h_pt} @ {s} exceeded 32 MiB: {} bytes",
            w_px * h_px * 4
        );
    }
    // Extreme 1-px-high wide strip downsamples cleanly below cap:
    let strip = vec![200u8; 4096 * 4];
    let (sw, sh, sbuf) = crate::block_flow::downsample_rgba_2x_until_cap(4096, 1, &strip, 1024);
    assert_eq!(sh, 1);
    assert!(sw <= 256 && sbuf.len() <= 1024);

    // 2) Dropping a `PlaygroundView` with unconsumed staged preview reclaims its `scope_id` immediately:
    let dropped_scope = {
        let transient = open(800, 600, PlaygroundOptions::default());
        let mut doc = make_pdf_doc(true);
        doc.blobs
            .insert("blob-pdf".into(), Arc::new(build_multi_page_valid_pdf(1)));
        let sc = transient.view(|v, cx| {
            v.set_document(doc, cx);
            v.pdf_viewer.scope_id
        });
        crate::block_flow::flush_native_pdf_previews();
        assert!(crate::block_flow::native_pdf_staged_bytes_for_scope(sc) > 0);
        sc
    };
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes_for_scope(dropped_scope),
        0,
        "dropping PlaygroundView must immediately clear staged previews for its scope_id"
    );

    // 3) Wide `4200x800 pt` 2-page PDF (`1.5x` clamped to `0.9752x < 1.0x`, ~12.2 MiB/page so
    //    both pages fit inside the 32 MiB mailbox simultaneously):
    //    Closing viewer / switching modes while embedded preview is (A) in-flight AND (B) staged
    //    in mailbox preserves page 0's exact clamped job (consumed once, 0 extra page-0 renders)
    //    while clearing page 1!
    let giant_pdf = Arc::new(build_custom_box_valid_pdf(2, 4200, 800));

    // Timing A: close viewer while jobs are queued/in-flight BEFORE `flush_native_pdf_previews`:
    let session_a = open(1280, 900, PlaygroundOptions::default());
    let mut doc_a = make_pdf_doc(true);
    doc_a
        .blobs
        .insert("blob-pdf".into(), Arc::clone(&giant_pdf));
    let renders_before_a = crate::block_flow::native_pdf_completed_renders();
    let scope_a = session_a.view(|v, cx| {
        v.set_document(doc_a, cx);
        v.pdf_viewer.scope_id
    });
    session_a.app.update(|cx| {
        session_a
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
                    OverlayEvent::PdfViewer(PdfViewerEvent::JumpToPage(1)),
                    w,
                    cx,
                );
                v.dispatch_overlay(OverlayEvent::PdfViewer(PdfViewerEvent::Close), w, cx);
            })
            .unwrap();
    });
    crate::block_flow::flush_native_pdf_previews();
    session_a.platform.run_until_parked();
    let _ = session_a.frame();
    let renders_after_a = crate::block_flow::native_pdf_completed_renders();
    assert!(
        session_a.view(|v, _| v.pdf_previews.contains_key("b-pdf")),
        "oversized in-flight embedded preview must survive viewer close on first pass"
    );
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes_for_scope(scope_a),
        0,
        "other pages must be cleared and embedded preview consumed cleanly"
    );
    let _ = session_a.frame();
    assert_eq!(
        crate::block_flow::native_pdf_completed_renders(),
        renders_after_a,
        "page 0 embedded preview must NOT trigger a second re-render ({renders_before_a} -> {renders_after_a})"
    );

    // Timing B: close viewer / switch modes AFTER `flush_native_pdf_previews` (staged in mailbox)
    //           BEFORE `run_until_parked()` consumes it:
    let session_b = open(1280, 900, PlaygroundOptions::default());
    let mut doc_b = make_pdf_doc(true);
    doc_b.blobs.insert("blob-pdf".into(), giant_pdf);
    let scope_b = session_b.view(|v, cx| {
        v.set_document(doc_b, cx);
        v.pdf_viewer.scope_id
    });
    session_b.app.update(|cx| {
        session_b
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
                    OverlayEvent::PdfViewer(PdfViewerEvent::JumpToPage(1)),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    crate::block_flow::flush_native_pdf_previews();
    let renders_staged_b = crate::block_flow::native_pdf_completed_renders();
    // Now both page 0 (clamped embed) and page 1 (viewer) finished into mailbox; switch modes to close viewer:
    session_b.app.update(|cx| {
        session_b
            .window
            .update(cx, |v, w, cx| {
                v.set_mode(PlaygroundMode::Edgeless, w, cx);
                v.set_mode(PlaygroundMode::Page, w, cx);
            })
            .unwrap();
    });
    session_b.platform.run_until_parked();
    let _ = session_b.frame();
    assert!(
        session_b.view(|v, _| v.pdf_previews.contains_key("b-pdf")),
        "oversized staged embedded preview must survive mode switch / viewer close without re-request"
    );
    assert_eq!(
        crate::block_flow::native_pdf_completed_renders(),
        renders_staged_b,
        "staged oversized embedded preview must be consumed directly with 0 extra renders"
    );
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes_for_scope(scope_b),
        0,
        "non-embedded page 1 staged bitmap must be drained on viewer close"
    );
}
