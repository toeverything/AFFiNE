#![cfg(not(target_arch = "wasm32"))]

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Weak},
};

use ui::{
    Application, AtlasKey, Bounds, Context, HeadlessPlatform, ImageFrame, ImageId, IntoElement,
    PlatformWindow, Render, RenderImage, RenderImageParams, RgbaImage, SharedString, Window,
    WindowBounds, WindowHandle, WindowOptions, div, img, point, prelude::*, px, size,
};
use ui_kit::{
    colorful_avatar_image,
    polychrome_svg::{
        drain_dropped_polychrome_svgs, svg_render_image_at_scale, svg_render_image_at_size,
        svg_render_image_cropped_start,
    },
    raster_cache::{DecodedImageCache, FetchDirective, FetchFailure, MAX_IMAGE_BYTES},
};

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 13 7"><path fill="red" d="M0 0H8V7H0Z"/><path fill="blue" d="M8 0H13V7H8Z"/></svg>"#;

fn dimensions(image: &RenderImage) -> (i32, i32) {
    let size = image.size(0);
    (size.width.0, size.height.0)
}

#[test]
fn svg_quantizes_and_rounds_up_device_dimensions() {
    for (scale, width, height) in [
        (0.5, 13, 7),
        (1.0, 13, 7),
        (1.24, 13, 7),
        (1.25, 20, 11),
        (1.74, 20, 11),
        (1.75, 26, 14),
        (2.0, 26, 14),
        (2.49, 26, 14),
        (2.5, 39, 21),
        (3.0, 39, 21),
        (4.0, 39, 21),
    ] {
        let image = svg_render_image_at_scale(SVG, scale).expect("SVG raster");
        assert_eq!(dimensions(&image), (width, height), "{scale}x");
    }
    for dark in [false, true] {
        assert_eq!(
            dimensions(&colorful_avatar_image("", dark).expect("portrait raster")),
            (144, 144)
        );
    }
    assert!(svg_render_image_at_scale("invalid SVG", 1.0).is_none());
}

#[test]
fn svg_fills_a_logical_size_shares_equal_device_sizes_and_refuses_invalid_sizes() {
    for (scale, side) in [(1.0, 40), (1.5, 60), (2.0, 80), (3.0, 120)] {
        let image = svg_render_image_at_size(SVG, 40.0, 40.0, scale).expect("SVG raster");
        assert_eq!(dimensions(&image), (side, side), "{scale}x");
    }
    let at_scale = svg_render_image_at_scale(SVG, 2.0).unwrap();
    for (width, height, scale) in [(13.0, 7.0, 2.0), (12.9, 6.6, 2.2)] {
        let at_size = svg_render_image_at_size(SVG, width, height, scale).unwrap();
        assert!(
            Arc::ptr_eq(&at_scale, &at_size),
            "{width}x{height} at {scale}x"
        );
    }
    for (width, height) in [
        (0.0, 7.0),
        (-1.0, 7.0),
        (f32::NAN, 7.0),
        (f32::INFINITY, 7.0),
        (13.0, f32::NAN),
        (8193.0, 1.0),
        (2048.0, 2048.0),
    ] {
        assert!(
            svg_render_image_at_size(SVG, width, height, 1.0).is_none(),
            "{width}x{height}"
        );
    }
}

#[test]
fn svg_crop_reuses_pixel_variants_and_keeps_the_end_pixels() {
    let full = svg_render_image_at_scale(SVG, 2.0).unwrap();
    assert_eq!(
        svg_render_image_cropped_start(SVG, 2.0, 13.0, 14.0)
            .unwrap()
            .id,
        full.id
    );
    let crop = svg_render_image_cropped_start(SVG, 2.0, 13.0, 5.0).unwrap();
    assert_eq!(dimensions(&crop), (10, 14));
    let expected: Vec<_> = full
        .as_bytes(0)
        .unwrap()
        .chunks_exact(26 * 4)
        .flat_map(|row| row[16 * 4..].iter().copied())
        .collect();
    assert_eq!(crop.as_bytes(0).unwrap(), expected);
    assert_eq!(
        svg_render_image_cropped_start(SVG, 2.1, 13.0, 5.1)
            .unwrap()
            .id,
        crop.id
    );
    assert_eq!(
        dimensions(&svg_render_image_cropped_start(SVG, 2.0, 13.0, 0.01).unwrap()),
        (1, 14)
    );
    for visible in [0.0, -1.0, f32::NAN] {
        assert!(svg_render_image_cropped_start(SVG, 2.0, 13.0, visible).is_none());
    }
}

#[test]
fn svg_evicts_the_least_recent_image_at_both_limits() {
    for (width, height, limit) in [(2, 2, 64), (1024, 1024, 2)] {
        let svgs: Vec<&'static str> = (0..=limit)
            .map(|index| {
                Box::leak(format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}"><path fill="red" d="M0 0H{width}V{height}H0Z"/><!-- {index} --></svg>"#
                ).into_boxed_str()) as &str
            })
            .collect();
        let ids: Vec<_> = svgs[..limit]
            .iter()
            .map(|svg| svg_render_image_at_scale(svg, 1.0).unwrap().id)
            .collect();
        assert_eq!(svg_render_image_at_scale(svgs[0], 1.0).unwrap().id, ids[0]);
        svg_render_image_at_scale(svgs[limit], 1.0).unwrap();
        assert_eq!(svg_render_image_at_scale(svgs[0], 1.0).unwrap().id, ids[0]);
        assert_ne!(svg_render_image_at_scale(svgs[1], 1.0).unwrap().id, ids[1]);
    }
    const OVER_BUDGET: &str =
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2048 2048"/>"#;
    assert!(svg_render_image_at_scale(OVER_BUDGET, 1.0).is_none());
}

struct RetainedImages(Vec<Arc<RenderImage>>);

impl Render for RetainedImages {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .children(self.0.iter().map(|image| img(image.clone()).size(px(16.0))))
    }
}

fn square_svg(color: &str) -> &'static str {
    Box::leak(
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024"><path fill="{color}" d="M0 0H1024V1024H0Z"/></svg>"#
        )
        .into_boxed_str(),
    )
}

fn in_atlas(window: &impl PlatformWindow, image_id: ImageId) -> bool {
    let rebuilt = Cell::new(false);
    window
        .sprite_atlas()
        .get_or_insert_with(
            AtlasKey::Image(RenderImageParams {
                image_id,
                frame_index: 0,
            }),
            &mut || {
                rebuilt.set(true);
                Ok(None)
            },
        )
        .unwrap();
    !rebuilt.get()
}

#[test]
fn svg_evicts_only_unheld_images_and_drain_removes_their_atlas_tiles() {
    let [a, b, c, d, e] = ["red", "lime", "blue", "gray", "teal"].map(square_svg);
    let image_a = svg_render_image_at_scale(a, 1.0).unwrap();
    let image_b = svg_render_image_at_scale(b, 1.0).unwrap();
    let (id_a, id_b) = (image_a.id, image_b.id);
    let (weak_a, weak_b) = (Arc::downgrade(&image_a), Arc::downgrade(&image_b));
    let platform = HeadlessPlatform::new(64, 64, 1.0);
    let handle: Rc<RefCell<Option<WindowHandle<RetainedImages>>>> = Rc::default();
    let handle_out = handle.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(64.0), px(64.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|_| RetainedImages(vec![image_a, image_b])),
            )
            .unwrap();
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle.borrow_mut().take().unwrap();
    let headless = platform.windows().into_iter().next().unwrap();
    let show = |cx: &mut ui::App, keep: usize| {
        window
            .update(cx, |view, _, cx| {
                view.0.truncate(keep);
                cx.notify();
            })
            .unwrap()
    };
    let sprites = |cx: &mut ui::App| {
        window
            .update(cx, |_, window, _| {
                window.rendered_scene().polychrome_sprites.len()
            })
            .unwrap()
    };
    let drain = |cx: &mut ui::App| {
        window
            .update(cx, |_, window, cx| {
                drain_dropped_polychrome_svgs(window, cx)
            })
            .unwrap()
    };
    headless.request_frame();
    assert_eq!(app.update(sprites), 2);
    assert!(in_atlas(&headless, id_a) && in_atlas(&headless, id_b));

    // The view keeps A, so the budget evicts B, the least recent image that nothing holds.
    app.update(|cx| show(cx, 1));
    headless.request_frame();
    assert_eq!(app.update(sprites), 1);
    svg_render_image_at_scale(c, 1.0).unwrap();
    assert!(Weak::upgrade(&weak_b).is_none());
    assert!(in_atlas(&headless, id_b));
    app.update(drain);
    assert!(!in_atlas(&headless, id_b));
    assert!(in_atlas(&headless, id_a));
    headless.request_frame();
    assert_eq!(app.update(sprites), 1);
    assert!(in_atlas(&headless, id_a));

    // Once the view lets A go, the budget can evict it.
    app.update(|cx| show(cx, 0));
    headless.request_frame();
    assert_eq!(app.update(sprites), 0);
    assert!(Weak::upgrade(&weak_a).is_some());
    for svg in [d, e] {
        svg_render_image_at_scale(svg, 1.0).unwrap();
    }
    app.update(drain);
    assert!(Weak::upgrade(&weak_a).is_none());
    assert!(!in_atlas(&headless, id_a));
}

#[test]
fn svg_refuses_images_while_held_images_fill_the_budget_and_crops_evict_their_source() {
    let [a, b, c] = ["red", "lime", "blue"].map(square_svg);
    let held = [a, b].map(|svg| svg_render_image_at_scale(svg, 1.0).unwrap());
    assert!(svg_render_image_at_scale(c, 1.0).is_none());
    assert!(svg_render_image_cropped_start(c, 1.0, 1024.0, 512.0).is_none());
    for (svg, image) in [a, b].into_iter().zip(&held) {
        assert_eq!(svg_render_image_at_scale(svg, 1.0).unwrap().id, image.id);
    }
    drop(held);

    // The 8 MiB source fills the budget, so the crop must evict it.
    let wide = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2048 1024"><path fill="red" d="M0 0H2048V1024H0Z"/></svg>"#;
    let crop = svg_render_image_cropped_start(wide, 1.0, 2048.0, 1024.0).unwrap();
    assert_eq!(dimensions(&crop), (1024, 1024));
}

fn start(cache: &mut DecodedImageCache, scope: &str, key: &str, now: f64) -> u64 {
    match cache.begin_fetch(scope.to_owned().into(), key.to_owned().into(), now) {
        FetchDirective::Start(generation) => generation,
        directive => panic!("expected a request, got {directive:?}"),
    }
}

fn image(width: u32, height: u32) -> Arc<RenderImage> {
    Arc::new(RenderImage::new([ImageFrame::new(RgbaImage::new(
        width, height,
    ))]))
}

fn backoff(cache: &mut DecodedImageCache, now: f64, deadline: f64) {
    assert!(matches!(
        cache.begin_fetch("a".into(), "image".into(), now),
        FetchDirective::BackoffUntil(value) if value == deadline
    ));
}

#[test]
fn raster_retries_transient_and_permanent_failures_at_their_deadlines() {
    let mut cache = DecodedImageCache::new();
    let mut now = 10.0;
    for (failure, delay) in [
        (FetchFailure::Transient, 15_000.0),
        (FetchFailure::Transient, 60_000.0),
        (FetchFailure::Transient, 300_000.0),
        (FetchFailure::Transient, 300_000.0),
        (FetchFailure::NotFound, 300_000.0),
        (FetchFailure::Transient, 15_000.0),
        (FetchFailure::Gone, 300_000.0),
        (FetchFailure::Invalid, 300_000.0),
    ] {
        let generation = start(&mut cache, "a", "image", now);
        assert!(matches!(
            cache.begin_fetch("a".into(), "image".into(), now),
            FetchDirective::InFlight
        ));
        assert!(
            cache
                .complete_fetch("a".into(), "image".into(), generation, now, Err(failure))
                .is_none()
        );
        backoff(&mut cache, now, now + delay);
        backoff(&mut cache, now + delay - 1.0, now + delay);
        now += delay;
    }
    start(&mut cache, "a", "image", now);
}

#[test]
fn raster_scope_clear_keeps_other_requests_and_rejects_old_completions() {
    let mut cache = DecodedImageCache::new();
    let old = start(&mut cache, "a", "image", 0.0);
    let other = start(&mut cache, "b", "image", 0.0);
    cache.clear_scope(&SharedString::from("a"));
    let new = start(&mut cache, "a", "image", 0.0);
    assert_ne!(old, new);
    let first = image(1, 1);
    let second = image(1, 1);
    assert_eq!(
        cache.complete_fetch("a".into(), "image".into(), old, 1.0, Ok((first.clone(), 1))),
        Some(first)
    );
    assert!(
        cache
            .complete_fetch(
                "a".into(),
                "image".into(),
                new,
                2.0,
                Ok((second.clone(), 1))
            )
            .is_none()
    );
    assert!(
        cache
            .complete_fetch(
                "b".into(),
                "image".into(),
                other,
                2.0,
                Ok((second.clone(), 1))
            )
            .is_none()
    );
    assert!(
        matches!(cache.begin_fetch("b".into(), "image".into(), 2.0), FetchDirective::Hit(hit) if hit.id == second.id)
    );
    cache.clear_scope(&SharedString::from("a"));
    assert_eq!(cache.take_dropped(), vec![second.clone()]);
    let third = start(&mut cache, "a", "image", 2.0);
    cache.clear();
    assert_eq!(cache.take_dropped(), vec![second.clone()]);
    assert_eq!(
        cache.complete_fetch(
            "a".into(),
            "image".into(),
            third,
            3.0,
            Ok((second.clone(), 1))
        ),
        Some(second)
    );
}

#[test]
fn raster_evicts_by_count_and_deduplicates_at_capacity() {
    let mut cache = DecodedImageCache::new();
    let ready = image(1, 1);
    for index in 0..128 {
        let key = index.to_string();
        let generation = start(&mut cache, "a", &key, 0.0);
        if index < 2 {
            assert!(
                cache
                    .complete_fetch(
                        "a".into(),
                        key.into(),
                        generation,
                        0.0,
                        Ok((ready.clone(), 4))
                    )
                    .is_none()
            );
        }
    }
    assert!(matches!(
        cache.begin_fetch("a".into(), "0".into(), 0.0),
        FetchDirective::Hit(_)
    ));
    start(&mut cache, "a", "128", 0.0);
    assert_eq!(cache.take_dropped(), vec![ready.clone()]);
    assert!(matches!(
        cache.begin_fetch("a".into(), "0".into(), 0.0),
        FetchDirective::Hit(_)
    ));
    start(&mut cache, "a", "1", 0.0);
    assert_eq!(cache.take_dropped(), vec![ready]);
    assert!(matches!(
        cache.begin_fetch("a".into(), "128".into(), 0.0),
        FetchDirective::InFlight
    ));
    assert!(matches!(
        cache.begin_fetch("a".into(), "129".into(), 0.0),
        FetchDirective::BackoffUntil(15_000.0)
    ));
}

#[test]
fn raster_charges_decoded_frames_and_encoded_bytes_and_rejects_oversize_images() {
    let mut cache = DecodedImageCache::new();
    let animated = Arc::new(RenderImage::new(vec![
        ImageFrame::new(RgbaImage::new(1024, 1024)),
        ImageFrame::new(RgbaImage::new(1024, 1024)),
    ]));
    let small = image(1, 1);
    for (key, image, raw_len) in [
        ("animated", animated.clone(), 1),
        ("b", small.clone(), MAX_IMAGE_BYTES),
        ("c", small.clone(), MAX_IMAGE_BYTES),
    ] {
        let generation = start(&mut cache, "a", key, 0.0);
        assert!(
            cache
                .complete_fetch(
                    "a".into(),
                    key.into(),
                    generation,
                    0.0,
                    Ok((image, raw_len))
                )
                .is_none()
        );
    }
    assert_eq!(cache.take_dropped(), vec![animated]);

    for (rejected, raw_len) in [(image(2048, 2049), 1), (small, MAX_IMAGE_BYTES + 1)] {
        cache.clear();
        let generation = start(&mut cache, "a", "image", 0.0);
        assert_eq!(
            cache.complete_fetch(
                "a".into(),
                "image".into(),
                generation,
                0.0,
                Ok((rejected.clone(), raw_len))
            ),
            Some(rejected)
        );
        backoff(&mut cache, 0.0, 300_000.0);
    }
}
