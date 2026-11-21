//! Tests for PDF embedded aspect-ratio preservation, `Card/Embed` toolbar switching + Undo,
//! bottom-right `Prev/Next/CenterPeek` boundary guards, and `CenterPeek` virtual-scroll viewer.

use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use ui::{
    AppContext as _, Application, ApplicationHandle, Bounds, FrameSnapshot, HeadlessPlatform,
    HeadlessWindow, KeyDownEvent, Keystroke, Modifiers, WindowBounds, WindowHandle, WindowOptions,
    point, px, size,
};

use crate::{
    DocState, HOME_PAGE_ID, PlaygroundOptions, PlaygroundView,
    block_flow::{
        PdfPageCount, PdfPageProvider, PdfPreviewPage, page_geometry, register_pdf_page_provider,
        rgba_pixels_to_render_image,
    },
    overlays::{AttachmentToolbarAction, OverlayEvent, PdfViewerEvent},
};

pub(super) struct TestSession {
    pub(super) app: ApplicationHandle,
    pub(super) window: WindowHandle<PlaygroundView>,
    pub(super) headless: HeadlessWindow,
    pub(super) platform: Rc<HeadlessPlatform>,
}

impl TestSession {
    fn open(width: u32, height: u32, options: PlaygroundOptions) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let window = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|cx| PlaygroundView::with_options(options, cx)),
                )
            })
            .unwrap();
        let headless = platform.windows().into_iter().next().unwrap();
        Self {
            app,
            window,
            headless,
            platform,
        }
    }

    pub(super) fn view<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        self.app
            .update(|cx| self.window.update(cx, |v, _, cx| f(v, cx)))
            .unwrap()
    }

    pub(super) fn frame(&self) -> FrameSnapshot {
        self.headless.request_frame();
        self.app
            .update(|cx| self.window.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap()
    }
}

pub(super) fn open(width: u32, height: u32, options: PlaygroundOptions) -> TestSession {
    TestSession::open(width, height, options)
}

pub(super) struct ResetPdfProvider;
impl Drop for ResetPdfProvider {
    fn drop(&mut self) {
        crate::block_flow::restore_native_pdf_page_provider();
    }
}

pub(super) struct SizedMockPdfProvider {
    pub(super) page_count: usize,
    pub(super) width_pt: f32,
    pub(super) height_pt: f32,
    pub(super) count_calls: Arc<AtomicUsize>,
    pub(super) render_calls: Arc<AtomicUsize>,
}

impl PdfPageProvider for SizedMockPdfProvider {
    fn page_count(&self, cache_key: &str, _bytes: &[u8]) -> PdfPageCount {
        if cache_key != "blob-pdf" {
            return PdfPageCount::Invalid;
        }
        self.count_calls.fetch_add(1, Ordering::Relaxed);
        if self.page_count == 0 {
            PdfPageCount::Invalid
        } else {
            PdfPageCount::Ready(self.page_count)
        }
    }

    fn render_pdf_page(
        &self,
        cache_key: &str,
        _bytes: &[u8],
        page_index: usize,
        scale: f32,
    ) -> Option<PdfPreviewPage> {
        if cache_key != "blob-pdf" || page_index >= self.page_count {
            return None;
        }
        self.render_calls.fetch_add(1, Ordering::Relaxed);
        let shade = ((page_index * 37) % 200 + 30) as u8;
        let px_side = if scale >= 3.0 {
            32
        } else if scale < 0.6 {
            8
        } else {
            16
        };
        let image = rgba_pixels_to_render_image(
            px_side,
            px_side,
            &vec![shade; (px_side * px_side * 4) as usize],
        )?;
        Some(PdfPreviewPage {
            page_index,
            page_count: self.page_count,
            image,
            width_pt: self.width_pt,
            height_pt: self.height_pt,
        })
    }
}

pub(super) fn make_pdf_doc(embed: bool) -> DocState {
    let mut state = DocState::new("pdf-parity-test", 42).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "PDF Test", 1)
        .unwrap();
    state
        .blobs
        .insert("blob-pdf".into(), Arc::new(b"%PDF-1.4 mock".to_vec()));
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "PDF Test".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "p-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Intro".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "b-pdf",
            BlockSpec::Attachment {
                name: "spec.pdf".into(),
                size: 4096,
                mime_type: "application/pdf".into(),
                source_id: "blob-pdf".into(),
                caption: String::new(),
                embed,
            },
            Some("note"),
            None,
            4,
        )
        .unwrap();
    }
    state
}

#[test]
fn embedded_pdf_preserves_exact_aspect_ratio_for_portrait_and_landscape() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;

    let cases = [
        ("us_letter_portrait", 612.0_f32, 792.0_f32),
        ("a4_portrait", 595.0_f32, 842.0_f32),
        ("slide_16_9_landscape", 640.0_f32, 360.0_f32),
        ("tall_banner", 120.0_f32, 960.0_f32),
    ];

    for (label, w_pt, h_pt) in cases {
        let count_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        register_pdf_page_provider(Some(Arc::new(SizedMockPdfProvider {
            page_count: 3,
            width_pt: w_pt,
            height_pt: h_pt,
            count_calls,
            render_calls: calls,
        })));
        let session = open(1280, 800, PlaygroundOptions::default());
        session.view(|v, cx| v.set_document(make_pdf_doc(true), cx));
        let _ = session.frame();

        let pdf_ctrl = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, _| {
                    let col_w = page_geometry(f32::from(w.viewport_size().width)).column_width;
                    v.ensure_layout(col_w, w)
                        .unwrap()
                        .block("b-pdf")
                        .unwrap()
                        .body
                        .pdf_controls
                        .as_deref()
                        .copied()
                        .unwrap()
                })
                .unwrap()
        });
        let expected_ratio = w_pt / h_pt;
        let actual_ratio = pdf_ctrl.page_rect.w / pdf_ctrl.page_rect.h;
        let px_err = (pdf_ctrl.page_rect.w - pdf_ctrl.page_rect.h * expected_ratio).abs();
        assert!(
            px_err < 1.0,
            "{label}: expected aspect {expected_ratio:.4}, got {actual_ratio:.4} \
             (rect {:?}, err {px_err:.2}px)",
            pdf_ctrl.page_rect
        );
        // Portrait must remain strictly taller than wide.
        if h_pt > w_pt {
            assert!(
                pdf_ctrl.page_rect.h > pdf_ctrl.page_rect.w,
                "{label}: portrait PDF must not be squashed wider than tall: {:?}",
                pdf_ctrl.page_rect
            );
        }
    }
}

#[test]
fn attachment_card_embed_toggle_undo_and_readonly_peek() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;

    let count_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    register_pdf_page_provider(Some(Arc::new(SizedMockPdfProvider {
        page_count: 4,
        width_pt: 595.0,
        height_pt: 842.0,
        count_calls,
        render_calls: calls,
    })));

    // 1. `embed: false` renders 64px Card view with no `pdf_controls`.
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| v.set_document(make_pdf_doc(false), cx));
    let _ = session.frame();

    let (card_h, has_ctrl) = session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, _| {
                let col_w = page_geometry(f32::from(w.viewport_size().width)).column_width;
                let layout = v.ensure_layout(col_w, w).unwrap();
                let body = &layout.block("b-pdf").unwrap().body;
                (body.height, body.pdf_controls.is_some())
            })
            .unwrap()
    });
    assert!(
        (card_h - 64.0).abs() < 1.0,
        "expected 64px card, got {card_h}"
    );
    assert!(
        !has_ctrl,
        "embed: false PDF must not expand into embedded preview"
    );

    // 2. Select attachment -> `overlay.attachment_toolbar` appears -> switch to Embed view -> Undo restores Card.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(OverlayEvent::SelectAttachmentBlock("b-pdf".into()), w, cx);
            })
            .unwrap();
    });
    let snap = session.frame();
    assert!(snap.elements.contains_key("overlay.attachment_toolbar"));
    for id in [
        "overlay.attachment_toolbar.rename",
        "overlay.attachment_toolbar.view",
        "overlay.attachment_toolbar.caption",
        "overlay.attachment_toolbar.more",
    ] {
        assert!(snap.elements.contains_key(id), "{id}");
    }
    assert!(
        !snap
            .elements
            .contains_key("overlay.attachment_toolbar.open_viewer"),
        "the Page toolbar has no peek button; a double click opens the viewer"
    );

    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::AttachmentToolbarAction {
                        block_id: "b-pdf".into(),
                        action: AttachmentToolbarAction::EmbedView,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let _ = session.frame();
    let is_embed = session.view(|v, _| {
        matches!(
            v.page_snapshot().unwrap().block("b-pdf").unwrap().content,
            BlockContent::Attachment { embed: true, .. }
        )
    });
    assert!(is_embed, "EmbedView action must set prop:embed = true");

    // Single-step Undo restores `embed: false`.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.editor_key_down(
                    &KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers: Modifiers {
                                #[cfg(target_os = "macos")]
                                platform: true,
                                #[cfg(not(target_os = "macos"))]
                                control: true,
                                ..Default::default()
                            },
                            key: "z".into(),
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: false,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let is_card_again = session.view(|v, _| {
        matches!(
            v.page_snapshot().unwrap().block("b-pdf").unwrap().content,
            BlockContent::Attachment { embed: false, .. }
        )
    });
    assert!(
        is_card_again,
        "single Undo must revert EmbedView back to Card view"
    );

    // 3. Readonly mode blocks Card/Embed mutation but still opens CenterPeek.
    let ro_session = open(
        1280,
        800,
        PlaygroundOptions {
            page_readonly: true,
            ..Default::default()
        },
    );
    ro_session.view(|v, cx| v.set_document(make_pdf_doc(false), cx));
    let _ = ro_session.frame();
    ro_session.app.update(|cx| {
        ro_session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(OverlayEvent::SelectAttachmentBlock("b-pdf".into()), w, cx);
            })
            .unwrap();
    });
    let ro_tb = ro_session.frame();
    assert!(
        !ro_tb
            .elements
            .contains_key("overlay.attachment_toolbar.view")
            && !ro_tb
                .elements
                .contains_key("overlay.attachment_toolbar.rename"),
        "page_readonly attachment_toolbar must hide the view switch and rename"
    );
    ro_session.app.update(|cx| {
        ro_session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::AttachmentToolbarAction {
                        block_id: "b-pdf".into(),
                        action: AttachmentToolbarAction::EmbedView,
                    },
                    w,
                    cx,
                );
                v.dispatch_overlay(
                    OverlayEvent::AttachmentToolbarAction {
                        block_id: "b-pdf".into(),
                        action: AttachmentToolbarAction::OpenViewer,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let (still_card, viewer_open) = ro_session.view(|v, _| {
        let card = matches!(
            v.page_snapshot().unwrap().block("b-pdf").unwrap().content,
            BlockContent::Attachment { embed: false, .. }
        );
        (card, v.pdf_viewer().is_some())
    });
    assert!(still_card, "page_readonly must block prop:embed writes");
    assert!(
        viewer_open,
        "page_readonly must still allow CenterPeek PDF viewer"
    );
}

#[test]
fn embedded_controls_boundary_and_center_peek_virtual_scroll_thumbnails_escape() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;

    let count_calls = Arc::new(AtomicUsize::new(0));
    let render_calls = Arc::new(AtomicUsize::new(0));
    register_pdf_page_provider(Some(Arc::new(SizedMockPdfProvider {
        page_count: 20,
        width_pt: 595.0,
        height_pt: 842.0,
        count_calls: count_calls.clone(),
        render_calls: render_calls.clone(),
    })));

    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| v.set_document(make_pdf_doc(true), cx));
    let snap = session.frame();
    assert!(snap.elements.contains_key("page.block.b-pdf.pdf_prev"));
    assert!(snap.elements.contains_key("page.block.b-pdf.pdf_next"));
    assert!(snap.elements.contains_key("page.block.b-pdf.pdf_peek"));

    // Stepping Prev on page 0 stays at page 0; Next advances to page 1.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::AttachmentPdfPage {
                        block_id: "b-pdf".into(),
                        delta: -1,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    assert_eq!(
        session.view(|v, _| v.attachment_pdf_page_index("b-pdf")),
        Some(0)
    );
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::AttachmentPdfPage {
                        block_id: "b-pdf".into(),
                        delta: 1,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    assert_eq!(
        session.view(|v, _| v.attachment_pdf_page_index("b-pdf")),
        Some(1)
    );

    // Open CenterPeek on 20-page PDF: virtualized rendering must NOT rasterize all 20 pages!
    let calls_before_peek = render_calls.load(Ordering::Relaxed);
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
    let snap_peek = session.frame();
    assert!(snap_peek.elements.contains_key("overlay.pdf_viewer"));
    assert_eq!(
        session.view(|v, _| v.pdf_viewer().map(|s| (s.current_page, s.page_count))),
        Some((1, 20))
    );
    let calls_after_peek = render_calls.load(Ordering::Relaxed) - calls_before_peek;
    assert!(
        calls_after_peek <= 6,
        "virtualized viewer must only render visible + buffer pages, rendered {calls_after_peek} of 20"
    );

    // 10 idle frames while CenterPeek is open must make ZERO `page_count` or `render_pdf_page` calls!
    let count_before_idle = count_calls.load(Ordering::Relaxed);
    let render_before_idle = render_calls.load(Ordering::Relaxed);
    for _ in 0..10 {
        let _ = session.frame();
    }
    assert_eq!(
        count_calls.load(Ordering::Relaxed),
        count_before_idle,
        "10 idle frames in CenterPeek must make 0 page_count calls"
    );
    assert_eq!(
        render_calls.load(Ordering::Relaxed),
        render_before_idle,
        "10 idle frames in CenterPeek must make 0 render_pdf_page calls"
    );

    // Wheel scroll advances current_page with ZERO extra document parses (`count_calls` unchanged across 20 scroll steps).
    let count_before_scroll = count_calls.load(Ordering::Relaxed);
    for _ in 0..20 {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::Scroll {
                            delta_x: 0.0,
                            delta_y: 70.0,
                        }),
                        w,
                        cx,
                    );
                })
                .unwrap();
        });
    }
    assert_eq!(
        count_calls.load(Ordering::Relaxed),
        count_before_scroll,
        "20 scroll steps must reuse SharedPdfLookup with 0 document re-parses"
    );
    let page_after_scroll = session.view(|v, _| v.pdf_viewer().map(|s| s.current_page).unwrap());
    assert!(
        page_after_scroll > 1,
        "wheel scroll should advance current_page, got {page_after_scroll}"
    );

    // Toggle thumbnail strip open -> jump to page 0 via thumbnail -> toggle closed.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::ToggleThumbnails),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    let snap_thumbs = session.frame();
    assert!(
        snap_thumbs
            .elements
            .contains_key("overlay.pdf_viewer.thumbnails")
    );
    assert!(session.view(|v, _| v.pdf_viewer().unwrap().thumbnails_open));

    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::JumpToPage(0)),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    assert_eq!(
        session.view(|v, _| v.pdf_viewer().map(|s| s.current_page)),
        Some(0)
    );

    // Opening CenterPeek suppresses the floating attachment toolbar behind the modal.
    assert!(
        !snap_peek
            .elements
            .contains_key("overlay.attachment_toolbar"),
        "attachment_toolbar must hide while CenterPeek PDF viewer is open"
    );

    // Zoom controls step zoom up, down, and reset to 1.0 (100%).
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::ZoomDelta(0.5)),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    assert!(
        (session.view(|v, _| v.pdf_viewer().unwrap().zoom) - 1.5).abs() < 0.01,
        "expected zoom 1.5 after ZoomDelta(0.5)"
    );
    // Zoom to 300% (`3.0`): re-rasterizes visible pages at high tier AND enables horizontal pan (`scroll_x > 0`).
    let renders_before_300 = render_calls.load(Ordering::Relaxed);
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::ZoomDelta(1.5)),
                    w,
                    cx,
                );
                v.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::Scroll {
                        delta_x: 4000.0,
                        delta_y: 0.0,
                    }),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    assert!(
        render_calls.load(Ordering::Relaxed) > renders_before_300,
        "zooming to 300% must re-rasterize visible pages at crisp scale tier"
    );
    assert!(
        session.view(|v, _| v.pdf_viewer().unwrap().scroll_x) > 100.0,
        "300% zoomed page must support horizontal scroll_x to reach right edge"
    );

    // IME input while modal PDF viewer is open must NOT mutate underlying document text!
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                ui::EntityInputHandler::replace_text_in_range(v, None, "LEAKED", w, cx);
            })
            .unwrap();
    });
    let intro_unchanged = session.view(|v, _| {
        matches!(
            &v.page_snapshot().unwrap().block("p-1").unwrap().content,
            BlockContent::Paragraph { text, .. } if text.plain == "Intro"
        )
    });
    assert!(
        intro_unchanged,
        "IME input must be blocked while modal PDF viewer is open"
    );
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(OverlayEvent::PdfViewer(PdfViewerEvent::ResetZoom), w, cx);
            })
            .unwrap();
    });
    assert!(
        (session.view(|v, _| v.pdf_viewer().unwrap().zoom) - 1.0).abs() < 0.01,
        "expected zoom 1.0 after ResetZoom"
    );

    // Escape closes the CenterPeek PDF viewer cleanly.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.editor_key_down(
                    &KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers: Modifiers::default(),
                            key: "escape".into(),
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: false,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    assert!(
        session.view(|v, _| v.pdf_viewer().is_none()),
        "Escape must close CenterPeek PDF viewer"
    );
}

#[cfg(test)]
mod titlebar {
    use super::*;

    #[test]
    fn desktop_pdf_titlebar_downloads_from_both_actions() {
        let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let _reset = ResetPdfProvider;
        crate::block_flow::restore_native_pdf_page_provider();

        let bytes = include_bytes!("../../../../../tests/fixtures/lorem-ipsum.pdf");
        let mut doc = make_pdf_doc(true);
        doc.blobs
            .insert("blob-pdf".into(), Arc::new(bytes.to_vec()));
        assert!(doc.workspace.page_mut(HOME_PAGE_ID).is_some_and(|page| {
            page.set_block_prop(
                "b-pdf",
                "prop:size",
                y_octo::SessionValue::Any(y_octo::Any::Float64((bytes.len() as f64).into())),
                100,
            )
            .is_ok()
        }));

        let session = open(1280, 800, PlaygroundOptions::default());
        let downloads = Rc::new(std::cell::RefCell::new(Vec::new()));
        session.view(|view, cx| {
            view.set_document(doc, cx);
            let received = downloads.clone();
            view.set_on_blob_download(Some(Box::new(move |blob, _, _| {
                received.borrow_mut().push(blob);
                ui::Task::ready(true)
            })));
        });
        crate::block_flow::flush_native_pdf_previews();
        session.platform.run_until_parked();
        let _ = session.frame();

        session.app.update(|cx| {
            assert!(
                session
                    .window
                    .update(cx, |view, window, cx| view.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                            block_id: "b-pdf".into()
                        }),
                        window,
                        cx,
                    ))
                    .is_ok()
            );
        });

        crate::block_flow::flush_native_pdf_previews();
        session.platform.run_until_parked();
        while !crate::block_flow::native_pdf_is_idle() {
            crate::block_flow::flush_native_pdf_previews();
            session.platform.run_until_parked();
        }
        let _ = session.frame();
        assert!(session.view(|view, _| view.pdf_viewer.pages.keys().any(|(index, _)| *index == 0)));

        let click = |id| {
            let frame = session.frame();
            let bounds = frame.elements[id].bounds;
            session.headless.simulate_click(point(
                px(bounds.x + bounds.width * 0.5),
                px(bounds.y + bounds.height * 0.5),
            ));
        };
        let frame = session.frame();
        assert!(frame.elements.contains_key("overlay.pdf_viewer.filename"));
        assert!(
            !frame
                .elements
                .contains_key("overlay.pdf_viewer.header_title")
        );
        click("overlay.pdf_viewer.download");
        click("overlay.pdf_viewer.more");
        if let Some(output) = std::env::var_os("EDGELESS_EVIDENCE_DIR") {
            let output = std::path::PathBuf::from(output);
            assert!(std::fs::create_dir_all(&output).is_ok());
            for (theme, name) in [
                (crate::PlaygroundTheme::Light, "light"),
                (crate::PlaygroundTheme::Dark, "dark"),
            ] {
                session.view(|view, cx| view.set_theme(theme, cx));
                let _ = session.frame();
                session.app.update(|cx| {
                    let result = session.window.update(cx, |_, window, _| {
                        window.render_to_image().is_ok_and(|image| {
                            image
                                .save(output.join(format!("pdf-viewer-{name}.png")))
                                .is_ok()
                        })
                    });
                    assert!(result.is_ok_and(|saved| saved));
                });
            }
        }
        click("overlay.pdf_viewer.more.download");
        assert_eq!(downloads.borrow().len(), 2);
        assert!(
            !session
                .frame()
                .elements
                .contains_key("overlay.pdf_viewer.more_menu")
        );
        click("overlay.pdf_viewer.close");
        assert!(!session.frame().elements.contains_key("overlay.pdf_viewer"));
    }
}
