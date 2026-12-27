use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use image::{Frame, RgbaImage};
use ui::{
    AppContext as _, Application, HeadlessPlatform, RenderImage, WindowBounds, WindowHandle,
    WindowOptions, bounds, point, px, size,
};

use super::*;
use crate::{DocState, PlaygroundOptions, PlaygroundView, theme::register_bundled_fonts};

/// A small valid PNG with more ancillary chunks than the header probe reads.
pub(crate) fn over_budget_png() -> Vec<u8> {
    let png = crate::showcase::showcase_gradient_png();
    let private_chunk = b"\0\0\0\0prVt\xA6\x87\x8C\x49";
    [&png[..33], &private_chunk.repeat(1025), &png[33..]].concat()
}

fn synthetic_render_image(width: u32, height: u32) -> Arc<RenderImage> {
    let buf = RgbaImage::from_pixel(width, height, image::Rgba([12, 34, 56, 255]));
    Arc::new(RenderImage::new(vec![Frame::new(buf)]))
}

fn with_headless_view(f: impl FnOnce(&ui::ApplicationHandle, &WindowHandle<PlaygroundView>)) {
    let platform = HeadlessPlatform::new(640, 480, 1.0);
    let handle_cell: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let app = Application::with_platform(platform).run_embedded(move |cx| {
        register_bundled_fonts(cx).expect("register bundled fonts");
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds(
                        point(px(0.0), px(0.0)),
                        size(px(640.0), px(480.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| cx.new(|cx| PlaygroundView::with_options(PlaygroundOptions::default(), cx)),
            )
            .expect("open headless window");
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle_cell.borrow_mut().take().expect("window handle");
    f(&app, &window);
}

#[test]
fn image_store_evicts_over_budget_preserves_undo_dedupes_shared_arc_and_waits_for_next_frame() {
    with_headless_view(|app, window| {
        let shared_img = synthetic_render_image(8, 8);
        let shared_id = shared_img.id;
        let img_a = synthetic_render_image(8, 8);
        let img_b = synthetic_render_image(8, 8);
        let id_a = img_a.id;
        let id_b = img_b.id;

        app.update(|cx| {
            window
                .update(cx, |view, _window, cx| {
                    view.images.clear();
                    view.images.reset_pending_for_test();

                    view.images
                        .insert("blob-a".into(), ImageSlot::Ready(img_a));
                    view.images
                        .reconcile_with_limits(&BTreeSet::from(["blob-a".into()]), 2, 1024);

                    view.images
                        .insert("blob-b".into(), ImageSlot::Ready(img_b));
                    view.images
                        .reconcile_with_limits(&BTreeSet::from(["blob-b".into()]), 2, 1024);

                    // Both slots point to the SAME Arc<RenderImage>.
                    view.images.insert(
                        "shared-1".into(),
                        ImageSlot::Ready(Arc::clone(&shared_img)),
                    );
                    view.images.insert(
                        "shared-2".into(),
                        ImageSlot::Ready(Arc::clone(&shared_img)),
                    );
                    // Unreferencing blob-a and blob-b stays within Undo budget (2 <= 2).
                    view.images.reconcile_with_limits(
                        &BTreeSet::from(["shared-1".into(), "shared-2".into()]),
                        2,
                        1024,
                    );
                    assert!(
                        matches!(view.images.get("blob-a"), Some(ImageSlot::Ready(i)) if i.id == id_a)
                    );
                    assert_eq!(view.images.pending_dropped_count(), 0);

                    // Undo re-referencing blob-a reuses the exact cached RenderImage.
                    view.images.reconcile_with_limits(
                        &BTreeSet::from([
                            "blob-a".into(),
                            "shared-1".into(),
                            "shared-2".into(),
                        ]),
                        2,
                        1024,
                    );
                    assert!(
                        matches!(view.images.get("blob-a"), Some(ImageSlot::Ready(i)) if i.id == id_a)
                    );

                    // Document switch clears all slots; shared-1 and shared-2 deduplicate by ImageId
                    // so pending_dropped holds only ONE Arc for shared_id (no strong_count==2 deadlock).
                    let mut next_doc = DocState::new("next-doc", 7).expect("doc state");
                    if let Some(page) = next_doc.workspace.page_mut("next-doc") {
                        let _ = page.add_block(
                            "p-next",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "hello".into(),
                            },
                            None,
                            None,
                            1,
                        );
                    }
                    view.set_document(next_doc, cx);
                    assert!(view.images.is_empty());
                    assert!(view.images.pending_dropped_contains(id_a));
                    assert!(view.images.pending_dropped_contains(id_b));
                    assert!(view.images.pending_dropped_contains(shared_id));
                    assert_eq!(view.images.pending_dropped_count(), 3);
                })
                .expect("update view");
        });

        // While local `shared_img` is still held externally (strong_count == 2), frame-head
        // drain reclaims `img_a` and `img_b` but keeps `shared_id` queued.
        app.update(|cx| {
            window
                .update(cx, |view, window, _cx| {
                    view.images.drain_pending_dropped(window);
                    assert_eq!(view.images.pending_dropped_count(), 1);
                    assert!(view.images.pending_dropped_contains(shared_id));
                })
                .expect("drain with external hold");
        });

        // Drop external handle so only pending_dropped owns shared_img (strong_count == 1).
        drop(shared_img);

        // Next frame-head drain reclaims shared_img; an image retired AFTER frame-head drain
        // stays queued until the following frame-head drain.
        app.update(|cx| {
            window
                .update(cx, |view, window, _cx| {
                    let same_frame_img = synthetic_render_image(4, 4);
                    let same_frame_id = same_frame_img.id;
                    view.images.drain_pending_dropped(window);
                    assert_eq!(view.images.pending_dropped_count(), 0);

                    view.images
                        .insert("same-frame".into(), ImageSlot::Ready(same_frame_img));
                    view.images.clear();
                    assert!(view.images.pending_dropped_contains(same_frame_id));
                    // Still queued until next frame-head drain_pending_dropped runs.
                    assert_eq!(view.images.pending_dropped_count(), 1);
                    view.images.drain_pending_dropped(window);
                    assert_eq!(view.images.pending_dropped_count(), 0);
                })
                .expect("drain dropped images");
        });
    });
}

#[test]
fn active_page_refresh_clears_stale_directory_snapshot_and_republishes_when_inactive() {
    use blocksuite_editor::WorkspaceDocDirectory as _;

    with_headless_view(|app, window| {
        app.update(|cx| {
            window
                .update(cx, |view, _w, cx| {
                    let mut doc = DocState::new("ws-dir-test", 11).expect("doc state");
                    doc.workspace
                        .create_page("page-a", "Page A", 1)
                        .expect("create page-a");
                    doc.workspace
                        .create_page("page-b", "Page B", 1)
                        .expect("create page-b");
                    if let Some(pa) = doc.workspace.page_mut("page-a") {
                        let _ = pa.add_block(
                            "pa-root",
                            BlockSpec::Page {
                                title: "Page A".into(),
                            },
                            None,
                            None,
                            1,
                        );
                        let _ = pa.add_block(
                            "pa-note",
                            BlockSpec::Note { xywh: None },
                            Some("pa-root"),
                            None,
                            1,
                        );
                        let _ = pa.add_block(
                            "pa-p1",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "initial A".into(),
                            },
                            Some("pa-note"),
                            None,
                            1,
                        );
                    }
                    if let Some(pb) = doc.workspace.page_mut("page-b") {
                        let _ = pb.add_block(
                            "pb-root",
                            BlockSpec::Page {
                                title: "Page B".into(),
                            },
                            None,
                            None,
                            1,
                        );
                        let _ = pb.add_block(
                            "pb-note",
                            BlockSpec::Note { xywh: None },
                            Some("pb-root"),
                            None,
                            1,
                        );
                    }
                    view.set_document(doc, cx);

                    // Switch to page-b so page-a becomes non-active and caches its PageSnapshot.
                    view.page_id = Some("page-b".into());
                    view.refresh_document();
                    let id_a = crate::directory::EditorDocId::new("page-a");
                    assert!(
                        view.default_doc_directory.doc_snapshot(&id_a).is_some(),
                        "non-active page-a should publish its snapshot"
                    );

                    // Switch back to page-a (now active): stale directory snapshot must be cleared.
                    view.page_id = Some("page-a".into());
                    view.refresh_document();
                    assert!(
                        view.default_doc_directory.doc_snapshot(&id_a).is_none(),
                        "active page-a must clear stale directory snapshot instead of cloning"
                    );

                    // Mutate page-a, then switch to page-b: directory must republish fresh snapshot.
                    if let Some(pa) = view.state.workspace.page_mut("page-a") {
                        let _ = pa.add_block(
                            "pa-p2",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "updated A".into(),
                            },
                            Some("pa-note"),
                            None,
                            2,
                        );
                    }
                    view.page_id = Some("page-b".into());
                    view.refresh_document();
                    let republished = view
                        .default_doc_directory
                        .doc_snapshot(&id_a)
                        .expect("republished snapshot");
                    assert!(
                        republished.block("pa-p2").is_some(),
                        "republished snapshot must contain latest edit"
                    );
                })
                .expect("verify directory snapshot lifecycle");
        });
    });
}

#[test]
fn reconcile_drops_the_slot_and_the_queued_decode_of_unreferenced_sources() {
    let mut store = ImageStore::new();
    let bytes = Arc::new(Vec::new());
    #[cfg(not(target_family = "wasm"))]
    let mut flags = Vec::new();
    for (number, source_id) in [(1, "kept"), (2, "gone")] {
        store.insert(source_id.into(), ImageSlot::Loading(None));
        #[cfg(not(target_family = "wasm"))]
        {
            let cancelled = Arc::new(AtomicBool::new(false));
            flags.push((source_id, Arc::clone(&cancelled)));
            store.active_decodes.insert(
                source_id.into(),
                ActiveDecode {
                    token: number,
                    bytes: bytes.clone(),
                    cancelled,
                },
            );
        }
        #[cfg(target_family = "wasm")]
        {
            store.active_decodes.insert(
                source_id.into(),
                ActiveDecode {
                    token: number,
                    bytes: bytes.clone(),
                },
            );
            store
                .queued_decodes
                .push((source_id.into(), bytes.clone(), number));
        }
    }
    store.reconcile(&BTreeSet::from(["kept".to_string()]));
    assert!(store.contains_key("kept"));
    assert!(!store.contains_key("gone"));
    assert!(store.active_decodes.contains_key("kept"));
    assert!(!store.active_decodes.contains_key("gone"));
    #[cfg(not(target_family = "wasm"))]
    {
        assert!(!flags[0].1.load(Ordering::Acquire));
        assert!(flags[1].1.load(Ordering::Acquire));
    }
    #[cfg(target_family = "wasm")]
    {
        let queued: Vec<&str> = store
            .queued_decodes
            .iter()
            .map(|(source_id, ..)| source_id.as_str())
            .collect();
        assert_eq!(queued, ["kept"]);
    }
}
