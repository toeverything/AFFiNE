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

#[test]
fn canvas_attachment_toolbar_orders_actions_replaces_files_and_only_offers_reload_when_available() {
    use crate::edgeless::EdgelessElementAction;
    use ui::{point, px};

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

    const TOOLBAR: &str = "chrome.edgeless_element_toolbar";
    const ID: &str = "b-pdf";
    let mut state = make_pdf_doc(true);
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block("surface", BlockSpec::Surface, Some("root"), None, 10)
        .unwrap();
    page.reparent_block(ID, "note", "surface", 0, 11).unwrap();
    page.set_block_xywh(ID, [410.0, 260.0, 260.0, 240.0], 12)
        .unwrap();
    page.set_block_caption(ID, "Original caption", 13).unwrap();
    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let calls = Rc::new(Cell::new(0));
    let picker: crate::ImagePickerFn = Rc::new({
        let calls = calls.clone();
        move || calls.set(calls.get() + 1)
    });
    session.view(|v, cx| {
        v.set_document(state, cx);
        v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
        v.set_on_blob_download(Some(Box::new(|_, _, _| ui::Task::ready(false))));
    });
    session.frame();

    for (readonly, has_picker, expected) in [
        (true, true, &[][..]),
        (
            false,
            false,
            &["media_style", "media_download", "media_caption"][..],
        ),
        (
            false,
            true,
            &[
                "media_style",
                "media_replace",
                "media_download",
                "media_caption",
            ][..],
        ),
    ] {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.set_edgeless_readonly(readonly, window, cx);
                    view.set_attachment_picker(has_picker.then(|| picker.clone()));
                    view.edgeless_set_selection([ID.into()], cx);
                    if !has_picker || readonly {
                        view.apply_edgeless_element_action(EdgelessElementAction::MediaReplace, cx);
                    }
                })
                .unwrap();
        });
        let snap = session.frame();
        let mut items: Vec<_> = [
            "media_style",
            "media_replace",
            "media_download",
            "media_caption",
        ]
        .into_iter()
        .filter_map(|id| {
            snap.elements
                .get(&format!("{TOOLBAR}.{id}"))
                .map(|e| (e.bounds.x, id))
        })
        .collect();
        items.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(
            items.into_iter().map(|(_, id)| id).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(calls.get(), 0);
    }

    let click = |suffix: &str| {
        let snap = session.frame();
        let bounds = snap.elements[&format!("{TOOLBAR}.{suffix}")].bounds;
        session.headless.simulate_click(point(
            px(bounds.x + bounds.width * 0.5),
            px(bounds.y + bounds.height * 0.5),
        ));
        session.platform.run_until_parked();
    };
    let before_reload = renders.load(Ordering::Relaxed);
    let commits = session.view(|v, _| v.local_commits());
    click("more");
    click("more.reload");
    assert!(renders.load(Ordering::Relaxed) > before_reload);
    assert_eq!(session.view(|v, _| v.local_commits()), commits);

    click("media_replace");
    assert_eq!(calls.get(), 1);
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                let pending = view.pending_media_pick.as_ref().unwrap();
                assert!(pending.replace);
                assert_eq!(pending.anchor.0, ID);
                view.insert_picked_attachment_for_request(
                    Some(pending.request_id),
                    false,
                    b"new file",
                    "new.txt",
                    "text/plain",
                    window,
                    cx,
                )
                .unwrap();
                let node = view.page_snapshot().unwrap().block(ID).unwrap();
                let BlockContent::Attachment {
                    name,
                    source_id,
                    caption,
                    embed,
                    ..
                } = &node.content
                else {
                    panic!("expected an attachment");
                };
                assert_eq!(name, "new.txt");
                assert_eq!(caption, "Original caption");
                assert!(!embed);
                assert_eq!(
                    view.state.blobs.get(source_id).unwrap().as_slice(),
                    b"new file"
                );
                assert_eq!(view.local_commits(), commits + 1);
                assert_eq!(view.edgeless.authoring.single_selected().unwrap().id, ID);
            })
            .unwrap();
    });

    click("more");
    let menu = session.frame();
    assert!(menu.elements.contains_key(&format!("{TOOLBAR}.more.copy")));
    assert!(
        !menu
            .elements
            .contains_key(&format!("{TOOLBAR}.more.reload"))
    );

    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.history(false, window, cx).unwrap();
                assert!(
                    matches!(&view.page_snapshot().unwrap().block(ID).unwrap().content,
                BlockContent::Attachment { source_id, embed: true, .. } if source_id == "blob-pdf")
                );
            })
            .unwrap();
    });
}
