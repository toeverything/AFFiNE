//! Primitives draw exactly the pixels whose centers are in their local clip, and
//! none where the clip is empty, even when it runs through pixel centers. No edge
//! of a clip with an area is on a pixel center, so the test does not tell whether
//! a clip includes its edges.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::borrow::Cow;

use ui::{
    AtlasKey, AtlasTile, Background, Bounds, ContentMask, Corners, DevicePixels, ImageId,
    MonochromeSprite, Path, PathId, PlatformHeadlessRenderer, Point, PolychromeSprite, Primitive,
    Quad, RenderImageParams, RenderSvgParams, ScaledPixels, Scene, ScenePath, Shadow,
    TransformationMatrix, Underline, hsla, point, px, size,
};

use crate::atlas_uv_clamp::renderer;

const TILE: i32 = 8;
const FRAME: i32 = 16;

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
    Bounds::new(
        point(ScaledPixels(x), ScaledPixels(y)),
        size(ScaledPixels(width), ScaledPixels(height)),
    )
}

fn render(renderer: &mut impl PlatformHeadlessRenderer, scene: &mut Scene) -> image::RgbaImage {
    scene.finish();
    renderer
        .render_scene_to_image(scene, size(DevicePixels(FRAME), DevicePixels(FRAME)))
        .expect("render scene")
}

/// The square that each primitive draws.
fn square() -> Bounds<ScaledPixels> {
    rect(2., 2., 8., 8.)
}

/// The square drawn by each kind of primitive. Metal draws no subpixel sprites,
/// so they are not here.
fn squares(
    clip: Bounds<ScaledPixels>,
    monochrome: AtlasTile,
    polychrome: AtlasTile,
) -> [(&'static str, Primitive); 6] {
    let bounds = square();
    let content_mask = ContentMask {
        bounds: rect(0., 0., FRAME as f32, FRAME as f32),
    };
    let local_content_mask = ContentMask { bounds: clip };
    let transformation = TransformationMatrix::unit();
    let color = hsla(0., 1., 0.5, 1.);

    let corner = |x, y| point(px(x), px(y));
    let inside = Point::new(0., 1.);
    let mut path = Path::new(corner(2., 2.));
    for side in [corner(10., 2.), corner(2., 10.)] {
        path.push_triangle(
            (corner(2., 2.), side, corner(10., 10.)),
            (inside, inside, inside),
        );
    }

    let shadow = Shadow {
        order: 0,
        blur_radius: ScaledPixels(4.),
        bounds,
        corner_radii: Corners::default(),
        content_mask,
        color,
        element_bounds: bounds,
        element_corner_radii: Corners::default(),
        inset: 0,
        pad: 0,
        transformation,
        local_content_mask,
        pad2: [0; 2],
    };
    let quad = Quad {
        bounds,
        content_mask,
        background: Background::from(color),
        local_content_mask,
        ..Quad::default()
    };
    let path = ScenePath {
        id: PathId(0),
        order: 0,
        bounds,
        content_mask,
        local_content_mask,
        color: Background::from(color),
        scale_factor: 1.,
        transformation,
        vertices: path.vertices.clone(),
    };
    let underline = Underline {
        order: 0,
        pad: 0,
        bounds,
        content_mask,
        color,
        thickness: ScaledPixels(8.),
        wavy: false.into(),
        transformation,
        local_content_mask,
        pad2: [0; 2],
    };
    let monochrome = MonochromeSprite {
        order: 0,
        pad: 0,
        tile: monochrome,
        bounds,
        content_mask,
        color,
        transformation,
        local_content_mask,
    };
    let polychrome = PolychromeSprite {
        order: 0,
        pad: 0,
        tile: polychrome,
        grayscale: false.into(),
        opacity: 1.,
        bounds,
        content_mask,
        corner_radii: Corners::default(),
        transformation,
        local_content_mask,
        pad2: [0; 2],
    };
    [
        ("shadow", shadow.into()),
        ("quad", quad.into()),
        ("path", path.into()),
        ("underline", underline.into()),
        ("monochrome sprite", monochrome.into()),
        ("polychrome sprite", polychrome.into()),
    ]
}

#[test]
fn primitives_draw_only_pixels_in_their_local_clip() {
    let mut renderer = renderer();
    let atlas = renderer.sprite_atlas();
    let tile_size = size(DevicePixels(TILE), DevicePixels(TILE));
    let tile = |key: AtlasKey, texel: &[u8]| {
        let bytes = texel.repeat((TILE * TILE) as usize);
        atlas
            .get_or_insert_with(key, &mut || {
                Ok(Some((tile_size, Cow::Borrowed(bytes.as_slice()))))
            })
            .expect("atlas insert")
            .expect("atlas tile")
    };
    let svg = RenderSvgParams {
        path: "square".into(),
        size: tile_size,
    };
    let monochrome = tile(AtlasKey::Svg(svg), &[255]);
    let image = RenderImageParams {
        image_id: ImageId(1),
        frame_index: 0,
    };
    let polychrome = tile(AtlasKey::Image(image), &[200, 0, 200, 255]);

    let clips = [
        ("zero width", rect(4.5, 0., 0., 16.)),
        ("zero height", rect(0., 4.5, 16., 0.)),
        ("partial", rect(4., 4., 4., 4.)),
        ("unclipped", rect(-1e12, -1e12, 2e12, 2e12)),
    ];
    let blank = render(&mut renderer, &mut Scene::default());
    let mut wrong = Vec::new();
    for (clip, mask) in clips {
        for (name, primitive) in squares(mask, monochrome, polychrome) {
            let mut scene = Scene::default();
            scene.insert_primitive(primitive);
            let image = render(&mut renderer, &mut scene);
            let mut drawn = Vec::new();
            let mut exact = true;
            for (x, y, pixel) in image.enumerate_pixels() {
                let center = point(ScaledPixels(x as f32 + 0.5), ScaledPixels(y as f32 + 0.5));
                let in_clip = mask.contains(&center);
                let expected = in_clip && square().contains(&center);
                let inked = pixel != blank.get_pixel(x, y);
                // The blur of a shadow also draws outside the square.
                exact &= inked == expected || (name == "shadow" && inked && in_clip);
                if inked {
                    drawn.push((x, y));
                }
            }
            if !exact {
                wrong.push(format!("{name}, {clip}: drew {drawn:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
