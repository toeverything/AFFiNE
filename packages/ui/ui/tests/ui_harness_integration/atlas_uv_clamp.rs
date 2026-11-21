//! Atlas sprites sample only texels of their own tile at any scale and offset.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::{borrow::Cow, sync::Arc};

use ui::{
    AtlasKey, AtlasTile, Bounds, ContentMask, Corners, DevicePixels, ImageId, PlatformAtlas,
    PlatformHeadlessRenderer, PolychromeSprite, RenderImageParams, ScaledPixels, Scene,
    TransformationMatrix, point, size,
};

const TILE: i32 = 8;
const FRAME: i32 = 24;
const NEIGHBOR: [u8; 4] = [0, 255, 0, 255];

#[cfg(target_os = "macos")]
pub(crate) fn renderer() -> impl PlatformHeadlessRenderer {
    ui::MetalHeadlessRenderer::new().expect("headless Metal renderer")
}

#[cfg(target_os = "linux")]
pub(crate) fn renderer() -> impl PlatformHeadlessRenderer {
    ui::WgpuHeadlessRenderer::new().expect("headless wgpu renderer")
}

/// A texel of the sampled tile. The green channel is always zero, so any green
/// in the output comes from the neighbor tile. Red and blue are equal, so the
/// value does not depend on the RGBA or BGRA order of the atlas.
fn texel(x: i32, y: i32) -> [u8; 4] {
    let v = (40 + 24 * x + 3 * y) as u8;
    [v, 0, v, 255]
}

fn insert(
    atlas: &Arc<dyn PlatformAtlas>,
    id: usize,
    pixel: impl Fn(i32, i32) -> [u8; 4],
) -> AtlasTile {
    let bytes: Vec<u8> = (0..TILE)
        .flat_map(|y| (0..TILE).map(move |x| (x, y)))
        .flat_map(|(x, y)| pixel(x, y))
        .collect();
    let key = AtlasKey::Image(RenderImageParams {
        image_id: ImageId(id),
        frame_index: 0,
    });
    atlas
        .get_or_insert_with(key, &mut || {
            Ok(Some((
                size(DevicePixels(TILE), DevicePixels(TILE)),
                Cow::Borrowed(bytes.as_slice()),
            )))
        })
        .expect("atlas insert")
        .expect("atlas tile")
}

fn render(
    renderer: &mut impl PlatformHeadlessRenderer,
    tile: AtlasTile,
    origin: (f32, f32),
    scale: f32,
) -> image::RgbaImage {
    let frame = Bounds::new(
        point(ScaledPixels(0.), ScaledPixels(0.)),
        size(ScaledPixels(FRAME as f32), ScaledPixels(FRAME as f32)),
    );
    let edge = ScaledPixels(TILE as f32 * scale);
    let mut scene = Scene::default();
    scene.insert_primitive(PolychromeSprite {
        order: 0,
        pad: 0,
        tile,
        grayscale: false.into(),
        opacity: 1.0,
        bounds: Bounds::new(
            point(ScaledPixels(origin.0), ScaledPixels(origin.1)),
            size(edge, edge),
        ),
        content_mask: ContentMask { bounds: frame },
        corner_radii: Corners::default(),
        transformation: TransformationMatrix::unit(),
        local_content_mask: ContentMask { bounds: frame },
        pad2: [0; 2],
    });
    scene.finish();
    renderer
        .render_scene_to_image(&scene, size(DevicePixels(FRAME), DevicePixels(FRAME)))
        .expect("render scene")
}

#[test]
fn atlas_sprites_never_sample_neighbor_tiles() {
    let mut renderer = renderer();
    let atlas = renderer.sprite_atlas();
    // The neighbors surround the sampled tile on the shelf, so both horizontal
    // edges of the sampled tile touch another tile.
    let left = insert(&atlas, 1, |_, _| NEIGHBOR);
    let tile = insert(&atlas, 2, texel);
    let right = insert(&atlas, 3, |_, _| NEIGHBOR);
    for neighbor in [left, right] {
        assert_eq!(neighbor.texture_id, tile.texture_id);
        assert_eq!(neighbor.bounds.origin.y, tile.bounds.origin.y);
    }
    assert_eq!(
        left.bounds.origin.x + DevicePixels(TILE),
        tile.bounds.origin.x
    );
    assert_eq!(
        tile.bounds.origin.x + DevicePixels(TILE),
        right.bounds.origin.x
    );

    // (origin, scale): the fractional offsets put the first and last fragment
    // centers within half a texel of the tile edge.
    let cases = [
        ((4.0, 4.0), 1.0),
        ((4.4, 4.4), 0.64),
        ((4.9, 4.9), 0.64),
        ((4.3, 4.7), 0.5),
        ((4.25, 4.25), 1.37),
        ((4.6, 4.1), 2.5),
    ];
    for ((x, y), scale) in cases {
        let image = render(&mut renderer, tile, (x, y), scale);
        for (px, py, pixel) in image.enumerate_pixels() {
            assert_eq!(
                pixel.0[1], 0,
                "scale {scale} origin ({x}, {y}): pixel ({px}, {py}) = {:?} mixes a neighbor tile",
                pixel.0
            );
        }
    }

    // At unit scale on whole pixels each fragment samples one texel center.
    let image = render(&mut renderer, tile, (4.0, 4.0), 1.0);
    for (x, y) in (0..TILE).flat_map(|y| (0..TILE).map(move |x| (x, y))) {
        let pixel = image.get_pixel((x + 4) as u32, (y + 4) as u32);
        assert_eq!(pixel.0, texel(x, y), "unit scale texel ({x}, {y})");
    }
}
