//! Page sharing between embedded PDF cards, the fresh-card short cut of the preview refresh,
//! content identity on blob replacement, and the bounded session table under many documents.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use blocksuite_playground_doc::schema::BlockSpec;

use crate::{
    DocState, HOME_PAGE_ID, PlaygroundOptions, PlaygroundView,
    block_flow::{
        PdfPageCount, PdfPageProvider, PdfPreviewPage, fast_pdf_content_hash,
        flush_native_pdf_previews, native_pdf_completed_renders, register_pdf_page_provider,
        restore_native_pdf_page_provider, rgba_pixels_to_render_image,
    },
    overlays::{
        tests_pdf_viewer::{ResetPdfProvider, TestSession, open},
        tests_pdf_viewer_mobile::build_multi_page_valid_pdf,
    },
};

/// A valid PDF of `pages` small pages whose text carries `marker`. `pad` bytes of comment
/// come before and after the objects, so bytes can change outside the sampled hash windows.
fn small_pdf(marker: &str, pages: usize, pad: usize) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n%".to_vec();
    out.extend(std::iter::repeat_n(b'x', pad));
    out.push(b'\n');
    let mut offsets = Vec::new();
    let mut push = |out: &mut Vec<u8>, body: String| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", offsets.len()).as_bytes());
    };
    push(&mut out, "<< /Type /Catalog /Pages 2 0 R >>".into());
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 4 + i * 2)).collect();
    push(
        &mut out,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {pages} >>",
            kids.join(" ")
        ),
    );
    push(
        &mut out,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    );
    for i in 0..pages {
        push(
            &mut out,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] \
                 /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
                5 + i * 2
            ),
        );
        let stream =
            format!("0.2 0.4 0.8 rg 10 10 180 30 re f BT /F1 12 Tf 10 70 Td ({marker} {i}) Tj ET");
        push(
            &mut out,
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
        );
    }
    out.push(b'%');
    out.extend(std::iter::repeat_n(b'x', pad));
    out.push(b'\n');
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for off in &offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// A page with one embedded PDF card per `(block_id, source_id)` and the given blobs.
fn cards_doc(cards: &[(String, String)], blobs: Vec<(String, Arc<Vec<u8>>)>) -> DocState {
    let mut state = DocState::new("pdf-sharing-test", 43).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "PDF Sharing", 1)
        .unwrap();
    state.blobs.extend(blobs);
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "PDF Sharing".into(),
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
    for (idx, (block_id, source_id)) in cards.iter().enumerate() {
        page.add_block(
            block_id,
            BlockSpec::Attachment {
                name: format!("{block_id}.pdf"),
                size: 4096,
                mime_type: "application/pdf".into(),
                source_id: source_id.clone(),
                caption: String::new(),
                embed: true,
            },
            Some("note"),
            None,
            3 + idx as u64,
        )
        .unwrap();
    }
    state
}

fn settle_round(session: &TestSession) {
    flush_native_pdf_previews();
    session.platform.run_until_parked();
}

fn ready_cards(view: &PlaygroundView) -> usize {
    view.pdf_previews
        .values()
        .filter(|p| p.page_count > 0)
        .count()
}

/// Distinct images the cards show and their CPU RGBA bytes.
fn card_images(view: &PlaygroundView) -> (usize, usize) {
    let mut seen = HashSet::new();
    let mut bytes = 0;
    for page in view.pdf_previews.values() {
        if seen.insert(page.image.id) {
            let px = page.image.size(0);
            bytes += i32::from(px.width) as usize * i32::from(px.height) as usize * 4;
        }
    }
    (seen.len(), bytes)
}

#[test]
fn pdf_cards_of_one_page_share_one_image_and_still_page_independently() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    restore_native_pdf_page_provider();

    let cards: Vec<(String, String)> = (0..12)
        .map(|i| (format!("b-{i}"), "blob-shared".to_string()))
        .collect();
    let blob = Arc::new(build_multi_page_valid_pdf(3));
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| {
        v.set_document(
            cards_doc(&cards, vec![("blob-shared".into(), Arc::clone(&blob))]),
            cx,
        )
    });
    for _ in 0..3 {
        settle_round(&session);
    }
    let (ready, (images, rgba)) = session.view(|v, _| (ready_cards(v), card_images(v)));
    println!("12 cards of one page: ImageId {images}, CPU RGBA {rgba} B");
    assert_eq!(ready, 12);
    assert_eq!((images, rgba), (1, 4_506_384));

    session.view(|v, cx| v.step_attachment_pdf_page("b-5", 1, cx));
    for _ in 0..3 {
        settle_round(&session);
    }
    let pages: Vec<usize> = session.view(|v, _| {
        cards
            .iter()
            .map(|(block_id, _)| v.pdf_previews[block_id].page_index)
            .collect()
    });
    let expected: Vec<usize> = (0..12).map(|i| usize::from(i == 5)).collect();
    assert_eq!(pages, expected, "only the stepped card shows page 2");
    assert_eq!(session.view(|v, _| card_images(v).0), 2);
}

/// Synchronous provider that counts document opens and page renders.
struct CountingPdfProvider {
    opens: Arc<AtomicUsize>,
    renders: Arc<AtomicUsize>,
}

impl PdfPageProvider for CountingPdfProvider {
    fn page_count(&self, _cache_key: &str, _bytes: &[u8]) -> PdfPageCount {
        self.opens.fetch_add(1, Ordering::Relaxed);
        PdfPageCount::Ready(2)
    }

    fn render_pdf_page(
        &self,
        _cache_key: &str,
        _bytes: &[u8],
        page_index: usize,
        _scale: f32,
    ) -> Option<PdfPreviewPage> {
        self.renders.fetch_add(1, Ordering::Relaxed);
        Some(PdfPreviewPage {
            page_index,
            page_count: 2,
            image: rgba_pixels_to_render_image(4, 4, &[90; 64])?,
            width_pt: 200.0,
            height_pt: 120.0,
        })
    }
}

#[test]
fn pdf_fresh_cards_of_12_documents_skip_sessions_and_provider_for_40_refreshes() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    let opens = Arc::new(AtomicUsize::new(0));
    let renders = Arc::new(AtomicUsize::new(0));
    register_pdf_page_provider(Some(Arc::new(CountingPdfProvider {
        opens: Arc::clone(&opens),
        renders: Arc::clone(&renders),
    })));

    let cards: Vec<(String, String)> = (0..12)
        .map(|i| (format!("b-{i}"), format!("blob-{i}")))
        .collect();
    let blobs = (0..12)
        .map(|i| {
            (
                format!("blob-{i}"),
                Arc::new(format!("%PDF-1.4 mock {i}").into_bytes()),
            )
        })
        .collect();
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| v.set_document(cards_doc(&cards, blobs), cx));
    assert_eq!(session.view(|v, _| ready_cards(v)), 12);
    let before = (
        opens.load(Ordering::Relaxed),
        renders.load(Ordering::Relaxed),
        session.view(|v, _| v.pdf_viewer.doc_sessions.lru_order()),
    );
    for _ in 0..40 {
        session.view(|v, _| {
            let attachments = v.active_pdf_attachments();
            v.refresh_pdf_previews(&attachments);
        });
    }
    let after = (
        opens.load(Ordering::Relaxed),
        renders.load(Ordering::Relaxed),
        session.view(|v, _| v.pdf_viewer.doc_sessions.lru_order()),
    );
    println!(
        "12 documents, 40 refreshes: opens {} -> {}, renders {} -> {}",
        before.0, after.0, before.1, after.1
    );
    assert_eq!(before.2.len(), 8, "the session table stays at its capacity");
    assert_eq!(
        after, before,
        "fresh cards open nothing, render nothing, and leave the session order as it was"
    );
}

#[test]
fn pdf_card_rerenders_when_bytes_change_under_the_same_name_length_and_sampled_hash() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    restore_native_pdf_page_provider();

    let original = small_pdf("replace", 1, 200_000);
    let mut changed = original.clone();
    changed[30_000] = b'y';
    assert_eq!(original.len(), changed.len());
    assert_eq!(
        fast_pdf_content_hash(&original),
        fast_pdf_content_hash(&changed)
    );
    let cards = vec![("b-0".to_string(), "blob-r".to_string())];
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| {
        v.set_document(
            cards_doc(&cards, vec![("blob-r".into(), Arc::new(original.clone()))]),
            cx,
        )
    });
    for _ in 0..3 {
        settle_round(&session);
    }
    let shown = |s: &TestSession| s.view(|v, _| v.pdf_previews.get("b-0").map(|p| p.image.id));
    let first = shown(&session).expect("the card shows the first content");

    let cases = [
        (
            Arc::new(changed.clone()),
            true,
            "other bytes re-render the card",
        ),
        (Arc::new(changed), false, "an equal copy keeps the preview"),
    ];
    let mut current = first;
    for (bytes, rerenders, why) in cases {
        let renders_before = native_pdf_completed_renders();
        session.view(|v, cx| {
            v.edit_document(cx, |doc| {
                doc.blobs.insert("blob-r".into(), bytes);
            });
        });
        for _ in 0..3 {
            settle_round(&session);
        }
        let now = shown(&session).expect("the card shows a page");
        assert_eq!(now != current, rerenders, "{why}");
        assert_eq!(
            native_pdf_completed_renders() > renders_before,
            rerenders,
            "{why}"
        );
        current = now;
    }
}

#[test]
fn pdf_100_documents_all_show_without_user_input_under_8_sessions() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    restore_native_pdf_page_provider();

    let cards: Vec<(String, String)> = (0..100)
        .map(|i| (format!("b-{i}"), format!("blob-{i}")))
        .collect();
    let blobs = (0..100)
        .map(|i| {
            (
                format!("blob-{i}"),
                Arc::new(small_pdf(&format!("doc {i}"), 1, 0)),
            )
        })
        .collect();
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| v.set_document(cards_doc(&cards, blobs), cx));
    let mut rounds = 0;
    while session.view(|v, _| ready_cards(v)) < 100 && rounds < 40 {
        settle_round(&session);
        rounds += 1;
        let sessions = session.view(|v, _| v.pdf_viewer.doc_sessions.lru_order().len());
        assert!(sessions <= 8, "round {rounds}: {sessions} sessions");
    }
    println!("100 documents shown after {rounds} rounds of background work");
    assert_eq!(session.view(|v, _| ready_cards(v)), 100);
    assert_eq!(session.view(|v, _| card_images(v).0), 100);

    session.view(|v, cx| v.set_document(cards_doc(&[], Vec::new()), cx));
    settle_round(&session);
    assert_eq!(
        session.view(|v, _| (
            v.pdf_previews.len(),
            v.pdf_viewer.doc_sessions.lru_order().len()
        )),
        (0, 0),
        "switching documents drains the previews and the sessions"
    );
}

fn set_source(
    view: &mut PlaygroundView,
    cx: &mut ui::Context<PlaygroundView>,
    edits: &[(String, String, Option<Arc<Vec<u8>>>)],
) {
    view.edit_document(cx, |doc| {
        for (clock, (block_id, source_id, bytes)) in edits.iter().enumerate() {
            if let Some(bytes) = bytes {
                doc.blobs.insert(source_id.clone(), Arc::clone(bytes));
            }
            doc.workspace
                .page_mut(HOME_PAGE_ID)
                .unwrap()
                .set_block_prop(
                    block_id,
                    "prop:sourceId",
                    y_octo::SessionValue::Any(y_octo::Any::String(source_id.clone())),
                    100 + clock as u64,
                )
                .unwrap();
        }
    });
}

#[test]
fn pdf_cards_switching_away_from_opening_documents_free_their_sessions_for_new_ones() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    restore_native_pdf_page_provider();

    let cards: Vec<(String, String)> = (0..8)
        .map(|i| (format!("b-{i}"), format!("old-{i}")))
        .collect();
    let blobs = (0..8)
        .map(|i| {
            (
                format!("old-{i}"),
                Arc::new(small_pdf(&format!("old {i}"), 1, 0)),
            )
        })
        .collect();
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| v.set_document(cards_doc(&cards, blobs), cx));
    assert_eq!(
        session.view(|v, _| v.pdf_viewer.doc_sessions.lru_order().len()),
        8,
        "all 8 sessions are opening"
    );
    let edits: Vec<(String, String, Option<Arc<Vec<u8>>>)> = (0..8)
        .map(|i| {
            let source = format!("new-{i}");
            let bytes = Arc::new(small_pdf(&format!("new {i}"), 1, 0));
            (format!("b-{i}"), source, Some(bytes))
        })
        .collect();
    session.view(|v, cx| set_source(v, cx, &edits));
    for _ in 0..4 {
        settle_round(&session);
    }
    let (sources, sessions, scope) = session.view(|v, _| {
        let mut sources: Vec<String> = v
            .pdf_preview_keys
            .values()
            .map(|(s, _, _)| s.clone())
            .collect();
        sources.sort();
        (
            sources,
            v.pdf_viewer.doc_sessions.lru_order(),
            v.pdf_viewer.scope_id,
        )
    });
    let expected: Vec<String> = (0..8).map(|i| format!("new-{i}")).collect();
    assert_eq!(sources, expected, "every card shows its new document");
    assert_eq!(session.view(|v, _| ready_cards(v)), 8);
    assert!(
        sessions.iter().all(|s| s.starts_with("new-")),
        "no session of the old documents is left: {sessions:?}"
    );
    assert_eq!(
        crate::block_flow::native_pdf_staged_bytes_for_scope(scope),
        0
    );
}

#[test]
fn pdf_card_leaves_the_error_state_when_broken_bytes_become_valid_under_the_same_sampled_hash() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    restore_native_pdf_page_provider();

    let valid = small_pdf("repaired", 1, 100_000);
    let at = valid
        .windows(13)
        .position(|w| w == b"/Kids [4 0 R]")
        .expect("the page tree lists its page");
    let mut broken = valid.clone();
    broken[at..at + 13].copy_from_slice(b"/Kids [9 9 R]");
    assert_eq!(
        fast_pdf_content_hash(&valid),
        fast_pdf_content_hash(&broken)
    );

    let cards = vec![("b-0".to_string(), "blob-fix".to_string())];
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| {
        v.set_document(
            cards_doc(&cards, vec![("blob-fix".into(), Arc::new(broken))]),
            cx,
        )
    });
    let page_count = |s: &TestSession| {
        for _ in 0..3 {
            settle_round(s);
        }
        s.view(|v, _| v.pdf_previews.get("b-0").map(|p| p.page_count))
    };
    assert_eq!(
        page_count(&session),
        Some(0),
        "broken bytes show the error state"
    );
    session.view(|v, cx| {
        v.edit_document(cx, |doc| {
            doc.blobs.insert("blob-fix".into(), Arc::new(valid));
        });
    });
    assert_eq!(page_count(&session), Some(1), "valid bytes render the page");
}
