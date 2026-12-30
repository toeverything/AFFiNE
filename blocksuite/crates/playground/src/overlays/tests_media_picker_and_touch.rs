//! Integration tests for multi-file media picker ordering, cancel & page/readonly guards,
//! Slash capability gating, touch corner-handle image resize, and ultra-wide/BMP edge cases.

use std::rc::Rc;

use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use ui::{AppContext, HeadlessPlatform};

use super::{OverlayEvent, SlashCommand};
use crate::{
    DocState, HOME_PAGE_ID, PlaygroundOptions, PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
};

pub(super) fn encode_test_png(width: u32, height: u32) -> Vec<u8> {
    let mut img = image::RgbaImage::new(width, height);
    for (x, y, p) in img.enumerate_pixels_mut() {
        *p = image::Rgba([(x * 17) as u8, (y * 29) as u8, (width * 7) as u8, 255]);
    }
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("encode png");
    out
}

fn build_multi_media_doc() -> DocState {
    let mut state = DocState::new("multi-media", 77).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Media", 1)
        .unwrap();
    state
        .workspace
        .create_page("page-other", "Other", 2)
        .unwrap();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Media".into(),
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
            Some(0),
            1,
        )
        .unwrap();
        for (idx, (id, text)) in [
            ("p-top", "Top"),
            ("p-a", ""),
            ("p-mid", "Middle"),
            ("p-b", ""),
            ("p-end", "End"),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.into(),
                },
                Some("note"),
                Some(idx as u64),
                2 + idx as u64,
            )
            .unwrap();
        }
        page.stop_capturing().unwrap();
    }
    {
        let other = state.workspace.ensure_page("page-other").unwrap();
        other
            .add_block(
                "other-root",
                BlockSpec::Page {
                    title: "Other".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        other
            .add_block(
                "other-note",
                BlockSpec::Note { xywh: None },
                Some("other-root"),
                Some(0),
                1,
            )
            .unwrap();
        other
            .add_block(
                "other-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Other".into(),
                },
                Some("other-note"),
                Some(0),
                2,
            )
            .unwrap();
        other.stop_capturing().unwrap();
    }
    state
}

fn note_summary(v: &PlaygroundView) -> Vec<String> {
    v.page_snapshot()
        .unwrap()
        .block("note")
        .unwrap()
        .children
        .iter()
        .map(|c| match &c.content {
            BlockContent::Paragraph { text, .. } => format!("P:{}", text.plain),
            BlockContent::Image { width, .. } => format!("IMG:{}", width.unwrap_or(0.0) as i32),
            BlockContent::Attachment { name, .. } => format!("ATT:{name}"),
            _ => "OTHER".into(),
        })
        .collect()
}

#[test]
fn media_picker_board_lock_cancels_only_an_active_board_request() {
    use crate::PlaygroundMode::{Edgeless, Page};

    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = ui::Application::with_platform(platform).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    app.update(|cx| {
        let win = cx
            .open_window(ui::WindowOptions::default(), |_, cx| {
                cx.new(|cx| PlaygroundView::with_options(PlaygroundOptions::default(), cx))
            })
            .unwrap();
        win.update(cx, |view, window, cx| {
            for mode in [Edgeless, Page] {
                view.set_document(build_multi_media_doc(), cx);
                view.set_mode_immediate(mode, cx);
                let before = note_summary(view);
                let id = view
                    .begin_media_pick(Some(("p-a".into(), true)), true)
                    .unwrap();
                view.set_edgeless_readonly(true, window, cx);
                assert_eq!(view.is_media_pick_request_valid(id), mode == Page);
                if mode == Edgeless {
                    assert!(view.pending_media_pick.is_none());
                    assert!(view.begin_media_pick(None, true).is_none());
                    view.insert_picked_attachment_bytes(b"x", "x.txt", "text/plain", window, cx)
                        .unwrap();
                    assert!(view.state.blobs.is_empty());
                }
                view.set_edgeless_readonly(false, window, cx);
                assert_eq!(view.is_media_pick_request_valid(id), mode == Page);
                view.insert_picked_attachment_for_request(
                    Some(id),
                    false,
                    b"x",
                    "x.txt",
                    "text/plain",
                    window,
                    cx,
                )
                .unwrap();
                assert_eq!(view.state.blobs.len(), usize::from(mode == Page));
                assert_eq!(note_summary(view) == before, mode == Edgeless);
            }
        })
        .unwrap();
    });
}

#[test]
fn multi_file_picker_ordering_cancel_readonly_and_capability_gating() {
    // 1. Empty paragraph `/image` with 2 files replaces `p-a` and appends second image right after it.
    for (is_image, on_empty) in [(true, true), (false, true), (true, false), (false, false)] {
        let state = build_multi_media_doc();
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut v = PlaygroundView::with_options(PlaygroundOptions::default(), cx);
                    v.set_document(state, cx);
                    v.set_image_picker(Some(Rc::new(|| {})));
                    v.set_attachment_picker(Some(Rc::new(|| {})));
                    v
                })
            })
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        let (target_block, offset) = if on_empty {
            (if is_image { "p-a" } else { "p-b" }, 0)
        } else {
            ("p-mid", 6)
        };
        let cmd = if is_image {
            SlashCommand::Image
        } else {
            SlashCommand::Attachment
        };
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.select_document_range(
                    DocumentSelection::caret(DocPoint::new(target_block, offset)),
                    w,
                    cx,
                );
                v.run_slash_command(target_block, cmd, false, w, cx)
                    .unwrap();
            })
            .unwrap();
        });
        hw.request_frame();
        for (idx, name) in [(0u32, "spec.txt"), (1u32, "second.txt")] {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    let ev = if is_image {
                        OverlayEvent::InsertImageBytes {
                            bytes: encode_test_png(16 + 8 * idx, 10),
                            caption: String::new(),
                        }
                    } else {
                        OverlayEvent::InsertAttachmentBytes {
                            name: name.into(),
                            mime_type: "text/plain".into(),
                            bytes: format!("file-{idx}").into_bytes(),
                        }
                    };
                    v.dispatch_overlay(ev, w, cx);
                })
                .unwrap();
            });
            hw.request_frame();
        }
        let summary = app.update(|cx| win.update(cx, |v, _, _| note_summary(v)).unwrap());
        let expected: Vec<&str> = match (is_image, on_empty) {
            (true, true) => vec!["P:Top", "IMG:16", "IMG:24", "P:Middle", "P:", "P:End"],
            (false, true) => vec![
                "P:Top",
                "P:",
                "P:Middle",
                "ATT:spec.txt",
                "ATT:second.txt",
                "P:End",
            ],
            (true, false) => vec!["P:Top", "P:", "P:Middle", "IMG:16", "IMG:24", "P:", "P:End"],
            (false, false) => vec![
                "P:Top",
                "P:",
                "P:Middle",
                "ATT:spec.txt",
                "ATT:second.txt",
                "P:",
                "P:End",
            ],
        };
        assert_eq!(summary, expected);
    }

    // 2. Cancelled picker + caret moved via `select_document_range` clears stale anchor;
    //    `page_readonly` and cross-page navigation reject late deliveries with 0 blob writes;
    //    host without pickers omits `/image` and `/attachment` from `SlashMenu`.
    let _pdf_lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = build_multi_media_doc();
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(PlaygroundOptions::default(), cx);
                v.set_document(state, cx);
                v
            })
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();

    // Host without pickers: `SlashMenu` omits `image` & `attachment`, and `/image` text is not stripped.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let items = blocksuite_editor::overlays::filter_slash_items_with_caps(
                "",
                true,
                v.can_pick_images(),
                v.can_pick_attachments(),
            );
            assert!(
                !items
                    .iter()
                    .any(|i| i.id == "image" || i.id == "attachment")
            );
            assert!(items.iter().any(|i| i.id == "link"));
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-a", 0)), w, cx);
            v.run_slash_command("p-a", SlashCommand::Image, false, w, cx)
                .unwrap();
            assert!(v.pending_media_pick.is_none());
        })
        .unwrap();
    });

    // Enable pickers -> open on `p-a` -> cancel & move caret to `p-end` -> delivery lands after `p-end`.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_image_picker(Some(Rc::new(|| {})));
            v.set_attachment_picker(Some(Rc::new(|| {})));
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-a", 0)), w, cx);
            v.run_slash_command("p-a", SlashCommand::Image, false, w, cx)
                .unwrap();
            assert!(v.pending_media_pick.is_some());
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-end", 3)), w, cx);
            assert!(v.pending_media_pick.is_none());
            v.dispatch_overlay(
                OverlayEvent::InsertImageBytes {
                    bytes: encode_test_png(20, 10),
                    caption: String::new(),
                },
                w,
                cx,
            );
            assert_eq!(
                note_summary(v),
                vec!["P:Top", "P:", "P:Middle", "P:", "P:End", "IMG:20"]
            );

            // Readonly rejects picked media with 0 new blobs.
            let blobs_before = v.state.blobs.len();
            v.set_page_readonly(true, cx);
            v.dispatch_overlay(
                OverlayEvent::InsertAttachmentBytes {
                    name: "blocked.txt".into(),
                    mime_type: "text/plain".into(),
                    bytes: b"nope".to_vec(),
                },
                w,
                cx,
            );
            assert_eq!(v.state.blobs.len(), blobs_before);

            // Cross-page navigation clears/rejects pending picker bound to HOME_PAGE_ID, AND
            // actually delivering late request-bound image/attachment bytes after switching to
            // writable `page-other` writes 0 blocks and 0 blobs onto `page-other`.
            v.set_page_readonly(false, cx);
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-a", 0)), w, cx);
            v.run_slash_command("p-a", SlashCommand::Attachment, false, w, cx)
                .unwrap();
            let req_page_a = v.pending_media_pick.as_ref().unwrap().request_id;
            v.open_linked_doc("page-other", Some(w), cx);
            assert!(v.pending_media_pick.is_none());
            let blobs_before_late = v.state.blobs.len();
            let other_children_before = v
                .page_snapshot()
                .unwrap()
                .block("other-note")
                .unwrap()
                .children
                .len();
            v.insert_picked_attachment_for_request(
                Some(req_page_a),
                false,
                b"late-from-page-a",
                "late.txt",
                "text/plain",
                w,
                cx,
            )
            .unwrap();
            v.insert_picked_image_for_request(
                Some(req_page_a),
                false,
                &encode_test_png(18, 12),
                "",
                w,
                cx,
            )
            .unwrap();
            assert_eq!(v.state.blobs.len(), blobs_before_late);
            assert_eq!(
                v.page_snapshot()
                    .unwrap()
                    .block("other-note")
                    .unwrap()
                    .children
                    .len(),
                other_children_before,
                "late picker delivery from Page A must never fall back into writable Page B"
            );

            // Switch back to HOME_PAGE_ID:
            // (a) Collaboratively deleting origin anchor `p-a` while picker `req_del` is open
            //     rejects both request-bound and untagged deliveries with 0 blob writes (no caret/Note fallback).
            v.open_linked_doc(HOME_PAGE_ID, Some(w), cx);
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-a", 0)), w, cx);
            v.run_slash_command("p-a", SlashCommand::Attachment, false, w, cx)
                .unwrap();
            let req_del = v.pending_media_pick.as_ref().unwrap().request_id;
            let blobs_before_del = v.state.blobs.len();
            let summary_after_del = {
                let page = v.state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                page.delete_block_subtree("note", "p-a", 99).unwrap();
                let snap = page.read_page_snapshot_arc().unwrap();
                v.snapshot = Some(snap);
                note_summary(v)
            };
            v.insert_picked_attachment_for_request(
                Some(req_del),
                false,
                b"orphan-after-anchor-deleted",
                "orphan.txt",
                "text/plain",
                w,
                cx,
            )
            .unwrap();
            assert_eq!(v.state.blobs.len(), blobs_before_del);
            assert_eq!(note_summary(v), summary_after_del);
            assert!(v.pending_media_pick.is_none());

            // (b) Interleaved picker requests: `req_1` on `p-b`, then `req_2` on `p-end`.
            //     Stale `finish_media_pick(req_1)` and stale delivery for `req_1` leave `req_2`
            //     intact with 0 blob writes; `req_2` then inserts cleanly after `p-end`.
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-b", 0)), w, cx);
            v.run_slash_command("p-b", SlashCommand::Attachment, false, w, cx)
                .unwrap();
            let req_1 = v.pending_media_pick.as_ref().unwrap().request_id;
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-end", 3)), w, cx);
            v.run_slash_command("p-end", SlashCommand::Attachment, false, w, cx)
                .unwrap();
            let req_2 = v.pending_media_pick.as_ref().unwrap().request_id;
            assert_ne!(req_1, req_2);
            let blobs_before_interleave = v.state.blobs.len();
            v.finish_media_pick(req_1);
            assert_eq!(
                v.pending_media_pick.as_ref().map(|p| p.request_id),
                Some(req_2)
            );
            v.insert_picked_attachment_for_request(
                Some(req_1),
                false,
                b"stale-req-1",
                "stale.txt",
                "text/plain",
                w,
                cx,
            )
            .unwrap();
            assert_eq!(v.state.blobs.len(), blobs_before_interleave);

            // Programmatic `insert_picked_pdf_bytes` inserts independently without borrowing or
            // advancing `pending_media_pick` (`req_2`'s anchor remains `("p-end", false)`).
            let anchor_before_pdf = v.pending_media_pick.as_ref().unwrap().anchor.clone();
            v.insert_picked_pdf_bytes(b"%PDF-1.4\n%%EOF\n", "direct.pdf", w, cx)
                .unwrap();
            assert_eq!(
                v.pending_media_pick
                    .as_ref()
                    .map(|p| (p.request_id, p.anchor.clone())),
                Some((req_2, anchor_before_pdf)),
                "programmatic PDF insertion must never consume or advance an open picker anchor"
            );

            v.insert_picked_attachment_for_request(
                Some(req_2),
                false,
                b"fresh-req-2",
                "fresh.txt",
                "text/plain",
                w,
                cx,
            )
            .unwrap();
            v.finish_media_pick(req_2);
            assert!(v.pending_media_pick.is_none());
            assert_eq!(
                note_summary(v),
                vec![
                    "P:Top",
                    "P:Middle",
                    "P:",
                    "P:End",
                    "ATT:fresh.txt",
                    "ATT:direct.pdf",
                    "IMG:20"
                ]
            );
        })
        .unwrap();
    });

    // (c) Multi-view process-global `AtomicU64` allocation: two distinct `PlaygroundView`
    //     instances never allocate colliding `request_id` tokens.
    let state2 = build_multi_media_doc();
    let win2 = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(PlaygroundOptions::default(), cx);
                v.set_document(state2, cx);
                v.set_image_picker(Some(Rc::new(|| {})));
                v
            })
        })
        .unwrap()
    });
    let (id_view_a, id_view_b) = app.update(|cx| {
        let a = win
            .update(cx, |v, w, cx| {
                v.select_document_range(DocumentSelection::caret(DocPoint::new("p-top", 0)), w, cx);
                v.run_slash_command("p-top", SlashCommand::Image, false, w, cx)
                    .unwrap();
                v.pending_media_pick.as_ref().unwrap().request_id
            })
            .unwrap();
        let b = win2
            .update(cx, |v, w, cx| {
                v.select_document_range(DocumentSelection::caret(DocPoint::new("p-top", 0)), w, cx);
                v.run_slash_command("p-top", SlashCommand::Image, false, w, cx)
                    .unwrap();
                v.pending_media_pick.as_ref().unwrap().request_id
            })
            .unwrap();
        (a, b)
    });
    assert!(
        id_view_b > id_view_a,
        "process-global request_id must advance monotonically across views ({id_view_a} vs {id_view_b})"
    );

    // 3. `register_platform_file_pickers` never double-borrows `AppCell` when invoked inside `win.update`,
    //    and `read_picked_file_bounded` rejects oversized files via `metadata().len()` before reading.
    app.update(|cx| crate::register_platform_file_pickers(win, cx));
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-end", 3)), w, cx);
            v.run_slash_command("p-end", SlashCommand::Image, false, w, cx)
                .unwrap();
            assert!(v.pending_media_pick.is_some());
        })
        .unwrap();
    });
    platform.run_until_parked();

    let tmp_path = std::env::temp_dir().join(format!(
        "affine-oversized-pick-test-{}.bin",
        std::process::id()
    ));
    {
        let f = std::fs::File::create(&tmp_path).unwrap();
        f.set_len(33 * 1024 * 1024).unwrap();
    }
    let bounded_res = crate::view_room::read_picked_file_bounded(&tmp_path, 32 * 1024 * 1024);
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(
        bounded_res,
        Err(crate::view_room::PickedFileError::TooLarge)
    );
}

#[test]
fn image_lightbox_actual_size_zooms_in_and_shields_embeds() {
    use crate::{
        FormFactor,
        overlays::tests::{element, open_with_options},
    };

    for (w, h, nw, nh, form_factor, close_inset) in [
        (1280, 800, 4000, 3000, FormFactor::Desktop, 46.0),
        (390, 844, 1600, 1200, FormFactor::Phone, 16.0),
    ] {
        let session = open_with_options(
            w,
            h,
            PlaygroundOptions {
                form_factor,
                ..Default::default()
            },
        );
        let mut state = build_multi_media_doc();
        state
            .blobs
            .insert("large-image".into(), encode_test_png(nw, nh).into());
        state
            .workspace
            .ensure_page(HOME_PAGE_ID)
            .unwrap()
            .add_block(
                "large-image-block",
                BlockSpec::Image {
                    source_id: "large-image".into(),
                    caption: String::new(),
                    width: 288.0,
                    height: 216.0,
                    xywh: None,
                },
                Some("note"),
                Some(0),
                20,
            )
            .unwrap();
        session.view(|v, cx| v.set_document(state, cx));
        session.overlay(OverlayEvent::OpenImageLightbox("large-image-block".into()));
        let fitted = session.settle();
        let close = element(&fitted, "overlay.image_lightbox.close").bounds;
        let touch = form_factor == FormFactor::Phone;
        let close_hit_size = if touch { 44.0 } else { 36.0 };
        let hit_inset = close_inset - (close_hit_size - 36.0) * 0.5;
        assert!((close.x - (w as f32 - hit_inset - close_hit_size)).abs() <= 0.5);
        assert_eq!(
            (close.y, close.width, close.height),
            (hit_inset, close_hit_size, close_hit_size)
        );
        if touch {
            let bar = element(&fitted, "overlay.image_lightbox.action_bar").bounds;
            assert!(bar.x >= 8.0 && bar.x + bar.width <= w as f32 - 8.0);
            for id in [
                "fit",
                "zoom_in",
                "zoom_out",
                "zoom_reset",
                "prev",
                "next",
                "copy",
                "delete",
            ] {
                let bounds = element(&fitted, &format!("overlay.image_lightbox.{id}")).bounds;
                assert!(
                    bounds.width >= 44.0 && bounds.height >= 44.0,
                    "{id}: {bounds:?}"
                );
            }
        }
        assert!(
            element(&fitted, "overlay.image_lightbox.image")
                .bounds
                .width
                < nw as f32 * 0.25
        );
        assert!(session.view(|v, _| v.flow.embeds_shielded));
        session.overlay(OverlayEvent::ImageLightboxActualSize);
        let actual = session.frame();
        let natural_width = element(&actual, "overlay.image_lightbox.image")
            .bounds
            .width;
        assert_eq!(natural_width, nw as f32);
        session.overlay(OverlayEvent::ImageLightboxZoom(0.25));
        let zoomed = session.frame();
        assert!(
            element(&zoomed, "overlay.image_lightbox.image")
                .bounds
                .width
                > natural_width
        );
        session.overlay(OverlayEvent::CloseImageLightbox);
        session.settle();
        assert!(!session.view(|v, _| v.flow.embeds_shielded));
    }
}

pub(super) fn lightbox_image_document(ids: &[&str]) -> DocState {
    let mut state = build_multi_media_doc();
    state
        .blobs
        .insert("small-image".into(), encode_test_png(8, 8).into());
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    for (index, &id) in ids.iter().enumerate() {
        page.add_block(
            id,
            BlockSpec::Image {
                source_id: "small-image".into(),
                caption: String::new(),
                width: 80.0,
                height: 80.0,
                xywh: None,
            },
            Some("note"),
            Some(index as u64),
            20,
        )
        .unwrap();
    }
    state
}

#[test]
fn image_lightbox_actual_size_keeps_an_eight_pixel_image_at_100_percent() {
    use super::tests::{element, open_with_options};

    let session = open_with_options(1280, 800, PlaygroundOptions::default());
    let state = lightbox_image_document(&["small-image-block"]);
    session.view(|v, cx| v.set_document(state, cx));
    session.overlay(OverlayEvent::OpenImageLightbox("small-image-block".into()));
    let fitted = session.settle();
    session.click(&fitted, "overlay.image_lightbox.zoom_in");

    let zoomed = session.frame();
    session.click(&zoomed, "overlay.image_lightbox.zoom_reset");
    let actual = session.frame();
    let image = element(&actual, "overlay.image_lightbox.image").bounds;
    let viewport = element(&actual, "overlay.image_lightbox.viewport").bounds;
    let scale = element(&actual, "overlay.image_lightbox.zoom_reset");
    assert_eq!((image.width, image.height), (8.0, 8.0));
    assert_eq!((viewport.width, viewport.height), (48.0, 48.0));
    assert_eq!(scale.text.as_deref(), Some("100%"));

    session.click(&actual, "overlay.image_lightbox.zoom_in");
    let zoomed = session.frame();
    let image = element(&zoomed, "overlay.image_lightbox.image").bounds;
    let scale = element(&zoomed, "overlay.image_lightbox.zoom_reset");
    assert_eq!((image.width, image.height), (10.0, 10.0));
    assert_eq!(scale.text.as_deref(), Some("125%"));
}

#[test]
fn image_lightbox_navigates_and_deletes_three_sibling_images() {
    use super::tests::open_with_options;

    let session = open_with_options(1280, 800, PlaygroundOptions::default());
    let state = lightbox_image_document(&["image-first", "image-middle", "image-last"]);
    session.view(|v, cx| v.set_document(state, cx));
    session.overlay(OverlayEvent::OpenImageLightbox("image-first".into()));
    session.settle();

    let assert_current = |expected| {
        session.view(|v, _| {
            assert_eq!(
                v.overlays().image_lightbox().map(|lb| lb.block_id.as_str()),
                expected,
            );
        });
    };
    for id in ["image-middle", "image-last", "image-last"] {
        session.key("right");
        assert_current(Some(id));
    }
    session.key("left");
    assert_current(Some("image-middle"));

    for (deleted, next) in [
        ("image-middle", Some("image-last")),
        ("image-last", Some("image-first")),
        ("image-first", None),
    ] {
        let frame = session.frame();
        session.click(&frame, "overlay.image_lightbox.delete");
        assert_current(next);
        session.view(|v, _| assert!(v.page_snapshot().unwrap().block(deleted).is_none()));
    }
}
