//! Playground attachment picker delivery, replacement history, and PDF reload.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use blocksuite_playground_doc::{read::BlockContent, schema::BlockSpec};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, block_flow::register_pdf_page_provider,
};

use super::{
    AttachmentToolbarAction, OverlayEvent,
    tests_pdf_viewer::{ResetPdfProvider, SizedMockPdfProvider, make_pdf_doc, open},
};

#[test]
fn attachment_replace_picker_discards_readonly_and_non_attachment_deliveries() {
    let session = open(
        1280,
        800,
        PlaygroundOptions {
            edgeless_readonly: true,
            ..Default::default()
        },
    );
    session.view(|v, cx| v.set_document(make_pdf_doc(false), cx));
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                let picker_calls = Rc::new(Cell::new(0));
                v.set_attachment_picker(Some({
                    let picker_calls = picker_calls.clone();
                    Rc::new(move || picker_calls.set(picker_calls.get() + 1))
                }));
                v.dispatch_overlay(
                    OverlayEvent::AttachmentToolbarAction {
                        block_id: "b-pdf".into(),
                        action: AttachmentToolbarAction::Replace,
                    },
                    w,
                    cx,
                );
                assert_eq!(picker_calls.get(), 1);
                let mut pending = v.pending_media_pick.clone().unwrap();
                assert!(pending.replace);
                let request_id = Some(pending.request_id);
                let before = v
                    .page_snapshot()
                    .unwrap()
                    .block("b-pdf")
                    .unwrap()
                    .content
                    .clone();
                let blobs = v.state.blobs.clone();
                assert!(v.blob_uploads.is_empty());

                v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
                assert!(v.active_mode_readonly());
                assert!(v.pending_media_pick.is_none());
                for retained_origin in [None, Some(pending.clone())] {
                    // Also exercise the delivery guard with an origin that survived a mode change.
                    v.pending_media_pick = retained_origin;
                    v.insert_picked_attachment_for_request(
                        request_id,
                        false,
                        b"new file",
                        "new.txt",
                        "text/plain",
                        w,
                        cx,
                    )
                    .unwrap();
                    assert_eq!(&*v.state.blobs, &*blobs);
                    assert_eq!(v.state.blobs.last_seq(), blobs.last_seq());
                    assert!(v.blob_uploads.is_empty());
                    assert_eq!(
                        v.page_snapshot().unwrap().block("b-pdf").unwrap().content,
                        before
                    );
                }

                v.set_mode_immediate(PlaygroundMode::Page, cx);
                pending.anchor.0 = "p-1".into();
                v.pending_media_pick = Some(pending);
                let before = v.page_snapshot().unwrap().clone();
                v.insert_picked_attachment_for_request(
                    request_id,
                    false,
                    b"new file",
                    "new.txt",
                    "text/plain",
                    w,
                    cx,
                )
                .unwrap();
                assert_eq!(&*v.state.blobs, &*blobs);
                assert_eq!(v.state.blobs.last_seq(), blobs.last_seq());
                assert!(v.blob_uploads.is_empty());
                assert_eq!(v.page_snapshot().unwrap(), &before);
            })
            .unwrap();
    });
}

#[test]
fn attachment_replace_preserves_caption_and_undo_then_reload_renders_again() {
    let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _reset = ResetPdfProvider;
    let renders = Arc::new(AtomicUsize::new(0));
    register_pdf_page_provider(Some(Arc::new(SizedMockPdfProvider {
        page_count: 2,
        width_pt: 595.0,
        height_pt: 842.0,
        count_calls: Arc::new(AtomicUsize::new(0)),
        render_calls: renders.clone(),
    })));

    let mut state = make_pdf_doc(true);
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.set_block_caption("b-pdf", "Original caption", 20)
        .unwrap();
    page.stop_capturing().unwrap();
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|v, cx| v.set_document(state, cx));
    let _ = session.frame();
    session.app.update(|cx| {
        session.window.update(cx, |v, w, cx| {
            let before = v.page_snapshot().unwrap().block("b-pdf").unwrap().content.clone();
            let commit_count = v.local_commits();
            v.replace_attachment_blob("b-pdf", BlockSpec::Attachment {
                name: "replacement.txt".into(),
                size: 12,
                mime_type: "text/plain".into(),
                source_id: "replacement".into(),
                caption: String::new(),
                embed: false,
            }, w, cx).unwrap();
            assert_eq!(v.local_commits(), commit_count + 1);
            assert!(matches!(
                &v.page_snapshot().unwrap().block("b-pdf").unwrap().content,
                BlockContent::Attachment { name, source_id, size: 12, mime_type, caption, embed: false }
                    if name == "replacement.txt" && source_id == "replacement"
                        && mime_type == "text/plain" && caption == "Original caption"
            ));
            v.history(false, w, cx).unwrap();
            assert_eq!(v.page_snapshot().unwrap().block("b-pdf").unwrap().content, before);

            assert!(v.pdf_previews.contains_key("b-pdf"));
            let before_reload = renders.load(Ordering::Relaxed);
            let commits = v.local_commits();
            v.reload_attachment("b-pdf", cx);
            assert!(v.pdf_previews.contains_key("b-pdf"));
            assert!(renders.load(Ordering::Relaxed) > before_reload);
            assert_eq!(v.page_snapshot().unwrap().block("b-pdf").unwrap().content, before);
            assert_eq!(v.local_commits(), commits);
        }).unwrap();
    });
}
