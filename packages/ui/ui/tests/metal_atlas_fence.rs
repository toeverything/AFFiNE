#![cfg(all(target_os = "macos", feature = "harness"))]

use std::{
    borrow::Cow,
    ptr,
    sync::{Arc, mpsc},
    time::Duration,
};

use block2::RcBlock;
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLCommandBuffer;
use ui::{
    AtlasKey, DevicePixels, ImageId, MetalHeadlessRenderer, PlatformHeadlessRenderer as _,
    RenderImageParams, Scene, Size, size,
};

fn image_key(id: usize) -> AtlasKey {
    AtlasKey::Image(RenderImageParams {
        image_id: ImageId(id),
        frame_index: 0,
    })
}

fn insert_polychrome(
    atlas: &Arc<dyn ui::PlatformAtlas>,
    id: usize,
    width: i32,
    height: i32,
) -> ui::AtlasTile {
    let tile_size: Size<DevicePixels> = size(DevicePixels(width), DevicePixels(height));
    let bytes = vec![0xABu8; (width as usize) * (height as usize) * 4];
    atlas
        .get_or_insert_with(image_key(id), &mut || {
            Ok(Some((tile_size, Cow::Borrowed(bytes.as_slice()))))
        })
        .expect("atlas insert should succeed")
        .expect("atlas insert should return tile")
}

#[test]
fn metal_atlas_defers_tile_reuse_until_command_buffer_completes() {
    let mut renderer = MetalHeadlessRenderer::new().expect("headless MetalRenderer");
    let atlas = renderer.sprite_atlas();

    // Insert a 64x64 image A and a 128x128 image B on the same polychrome atlas texture.
    // B keeps texture 0 referenced while A is the sole occupant of its 64x64 shelf.
    let tile_a = insert_polychrome(&atlas, 1, 64, 64);
    let tile_b = insert_polychrome(&atlas, 2, 128, 128);
    assert_eq!(tile_a.texture_id, tile_b.texture_id);
    assert_ne!(tile_a.bounds, tile_b.bounds);

    // Encode submission N (registers render_frame's completion handler with AtlasSubmissionGuard)
    // without committing it yet so submission N remains in flight.
    let frame_size: Size<DevicePixels> = size(DevicePixels(64), DevicePixels(64));
    let (_target, command_buffer, _) = renderer
        .renderer_mut()
        .encode_offscreen_frame(&Scene::default(), frame_size)
        .expect("encode offscreen frame");

    let (tx, rx) = mpsc::sync_channel::<()>(1);
    let done_block = RcBlock::new(
        move |_: ptr::NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
            let _ = tx.send(());
        },
    );
    // SAFETY: Metal copies the live block and invokes it once after command_buffer completes.
    unsafe {
        command_buffer.addCompletedHandler(RcBlock::as_ptr(&done_block));
    }

    // While submission N is in flight, removing A and inserting same-size C must NOT reuse A's
    // bounds on texture 0.
    atlas.remove(&image_key(1));
    let tile_c = insert_polychrome(&atlas, 3, 64, 64);
    assert_eq!(tile_c.texture_id, tile_a.texture_id);
    assert_ne!(
        tile_c.bounds, tile_a.bounds,
        "tile A's region must not be overwritten while submission N is still in flight"
    );

    // Commit and wait for GPU + completion handler execution.
    command_buffer.commit();
    command_buffer.waitUntilCompleted();
    rx.recv_timeout(Duration::from_secs(5))
        .expect("Metal completion handler should release atlas submission guard");

    // Remove C (no submission in flight -> immediately freed). Because A was reclaimed by
    // submission N's completion handler, the 64x64 shelf is now empty and D reuses A's exact
    // bounds on texture 0.
    atlas.remove(&image_key(3));
    let tile_d = insert_polychrome(&atlas, 4, 64, 64);
    assert_eq!(tile_d.texture_id, tile_a.texture_id);
    assert_eq!(
        tile_d.bounds, tile_a.bounds,
        "tile A's region should be reclaimed and reused after submission N completes"
    );
}

#[test]
fn metal_atlas_releases_fence_when_uncommitted_command_buffer_is_dropped() {
    let mut renderer = MetalHeadlessRenderer::new().expect("headless MetalRenderer");
    let atlas = renderer.sprite_atlas();

    let tile_a = insert_polychrome(&atlas, 10, 64, 64);
    let tile_b = insert_polychrome(&atlas, 11, 128, 128);
    assert_eq!(tile_a.texture_id, tile_b.texture_id);

    let frame_size: Size<DevicePixels> = size(DevicePixels(64), DevicePixels(64));
    let tile_c = objc2::rc::autoreleasepool(|_| {
        let (_target, command_buffer, _) = renderer
            .renderer_mut()
            .encode_offscreen_frame(&Scene::default(), frame_size)
            .expect("encode offscreen frame");
        atlas.remove(&image_key(10));
        let tile_c = insert_polychrome(&atlas, 12, 64, 64);
        assert_eq!(tile_c.texture_id, tile_a.texture_id);
        assert_ne!(tile_c.bounds, tile_a.bounds);
        drop(command_buffer);
        tile_c
    });
    assert_eq!(tile_c.texture_id, tile_a.texture_id);

    // Dropping the uncommitted command buffer must drop AtlasSubmissionGuard and reclaim tile A.
    atlas.remove(&image_key(12));
    let tile_d = insert_polychrome(&atlas, 13, 64, 64);
    assert_eq!(tile_d.texture_id, tile_a.texture_id);
    assert_eq!(
        tile_d.bounds, tile_a.bounds,
        "dropping uncommitted command buffer must release fence and reclaim tile A"
    );
}
