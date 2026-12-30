use std::time::Duration;

use blocksuite_editor::overlays::OverlayEvent;
use blocksuite_playground_doc::schema::BlockSpec;

use super::tests::{element, open_with_options};
use super::tests_media_picker_and_touch::lightbox_image_document;
use crate::{HOME_PAGE_ID, PlaygroundOptions};

#[test]
fn image_lightbox_bottom_bar_tooltips_anchor_above_and_clear_on_delete_and_disable() {
    let session = open_with_options(1280, 800, PlaygroundOptions::default());
    let mut state = lightbox_image_document(&["image-first", "image-middle", "image-last"]);
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "image-loading",
            BlockSpec::Image {
                source_id: "missing-blob".into(),
                caption: String::new(),
                width: 80.0,
                height: 80.0,
                xywh: None,
            },
            Some("note"),
            Some(2),
            21,
        )
        .unwrap();
    }
    session.view(|v, cx| {
        v.set_document(state, cx);
        v.set_on_blob_download(Some(Box::new(|_, _, _| ui::Task::ready(false))));
    });
    session.overlay(OverlayEvent::OpenImageLightbox("image-middle".into()));
    session.settle();

    let advance_ms = |ms: u64| {
        session.platform.advance_clock(Duration::from_millis(ms));
        session.headless.request_frame();
        session.platform.run_until_parked();
    };

    let assert_tip = |btn_id: &str, tip_id: &str, expected: &str| {
        let frame = session.frame();
        let btn = element(&frame, btn_id).bounds;
        session.pointer(btn.x + btn.width * 0.5, btn.y + btn.height * 0.5, false);
        advance_ms(600);
        let hovered = session.frame();
        let tip = element(&hovered, tip_id);
        assert_eq!(tip.text.as_deref(), Some(expected), "{tip_id}");
        let gap = btn.y - (tip.bounds.y + tip.bounds.height);
        assert!(
            gap >= 4.0,
            "{tip_id}: expected >= 4px above button, got gap={gap} (tip={:?}, btn={:?})",
            tip.bounds,
            btn
        );
        assert!(
            tip.bounds.x >= -0.5
                && tip.bounds.y >= -0.5
                && tip.bounds.x + tip.bounds.width <= 1280.5
                && tip.bounds.y + tip.bounds.height <= 800.5,
            "{tip_id}: clipped outside viewport: {:?}",
            tip.bounds
        );
        session.pointer(4.0, 4.0, false);
        session.settle();
    };

    for (suffix, expected) in [
        ("prev", "Previous"),
        ("next", "Next"),
        ("fit", "Fit to screen"),
        ("zoom_out", "Zoom out"),
        ("zoom_reset", "Reset scale"),
        ("zoom_in", "Zoom in"),
        ("download", "Download"),
        ("copy", "Copy to clipboard"),
        ("delete", "Delete"),
    ] {
        assert_tip(
            &format!("overlay.image_lightbox.{suffix}"),
            &format!("overlay.image_lightbox.{suffix}.tooltip"),
            expected,
        );
    }

    // 100ms in-flight hover click on Next -> navigates to image-loading (image unavailable while
    // Next remains enabled): show_tooltip flips false so no stale Next tooltip fires and no
    // hover tooltips mount while the image is loading/unavailable.
    let frame = session.frame();
    let next = element(&frame, "overlay.image_lightbox.next").bounds;
    let (nx, ny) = (next.x + next.width * 0.5, next.y + next.height * 0.5);
    session.pointer(nx, ny, false);
    advance_ms(100);
    session.press(nx, ny, 1);
    session.release(nx, ny);
    advance_ms(650);
    let loading_frame = session.frame();
    assert!(
        element(&loading_frame, "overlay.image_lightbox.prev").focused
            && element(&loading_frame, "overlay.image_lightbox.next").focused,
        "image-loading must sit between image-middle and image-last with prev/next enabled"
    );
    assert!(
        !element(&loading_frame, "overlay.image_lightbox.fit").focused
            && !loading_frame
                .elements
                .contains_key("overlay.image_lightbox.download"),
        "target image must be in loading/unavailable state (fit disabled, download hidden)"
    );
    assert!(
        !loading_frame
            .elements
            .contains_key("overlay.image_lightbox.next.tooltip"),
        "in-flight hover timer must not surface stale Next tooltip on loading/unavailable image"
    );
    for suffix in ["prev", "next", "zoom_reset", "delete"] {
        let btn = element(&loading_frame, &format!("overlay.image_lightbox.{suffix}")).bounds;
        session.pointer(btn.x + btn.width * 0.5, btn.y + btn.height * 0.5, false);
        advance_ms(600);
        let hovered = session.frame();
        assert!(
            !hovered
                .elements
                .contains_key(&format!("overlay.image_lightbox.{suffix}.tooltip")),
            "{suffix} must not mount hover tooltip while image is loading/unavailable"
        );
    }
    session.pointer(4.0, 4.0, false);
    session.settle();

    // Navigate back to image-middle, then 100ms in-flight hover click on Previous -> reaches
    // first image where Previous is disabled: element ID flips so no stale pre-click timer fires.
    let back_frame = session.frame();
    session.click(&back_frame, "overlay.image_lightbox.prev");
    let frame = session.frame();
    let prev = element(&frame, "overlay.image_lightbox.prev").bounds;
    let (px_c, py_c) = (prev.x + prev.width * 0.5, prev.y + prev.height * 0.5);
    session.pointer(px_c, py_c, false);
    advance_ms(100);
    session.press(px_c, py_c, 1);
    session.release(px_c, py_c);
    advance_ms(650);
    let after_disable = session.frame();
    assert!(
        !element(&after_disable, "overlay.image_lightbox.prev").focused
            && element(&after_disable, "overlay.image_lightbox.next").focused,
        "lightbox must have navigated to image-first where Previous is disabled"
    );
    assert!(
        !after_disable
            .elements
            .contains_key("overlay.image_lightbox.prev.tooltip"),
        "in-flight hover timer must not surface stale Previous tooltip after transition to disabled"
    );

    // Delete all 4 images; on the final Delete with an in-flight 100ms hover, closing the
    // lightbox must leave zero lingering Delete tooltip after 650ms.
    for _ in 0..3 {
        let f = session.frame();
        session.click(&f, "overlay.image_lightbox.delete");
    }
    let last_frame = session.frame();
    let del = element(&last_frame, "overlay.image_lightbox.delete").bounds;
    let (dx, dy) = (del.x + del.width * 0.5, del.y + del.height * 0.5);
    session.pointer(dx, dy, false);
    advance_ms(100);
    session.press(dx, dy, 1);
    session.release(dx, dy);
    advance_ms(650);
    let after_close = session.frame();
    assert!(
        !after_close.elements.contains_key("overlay.image_lightbox"),
        "lightbox must be closed after deleting the last image"
    );
    assert!(
        !after_close
            .elements
            .contains_key("overlay.image_lightbox.delete.tooltip"),
        "Delete tooltip must not linger after lightbox closes"
    );
}
