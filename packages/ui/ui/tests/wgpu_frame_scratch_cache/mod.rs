//! The instance bind groups of the wgpu renderer's frames: a frame that
//! repeats the one before creates none, a bind group that no frame used for
//! `KEEP_FRAMES` frames goes with the map of its buffer, empty arrays and
//! empty frames take no space, no write and no bind group, and in both
//! instance transports each frame draws the image that a new renderer draws.
//! Also the path rasterization passes: path batches that don't come near
//! each other share one, in any rounded clips, and each part of such a frame
//! draws as it draws alone; and path triangles, those the CPU places too,
//! upload once.
//!
//! A unit test module of `platform::wgpu::fast::bind_groups`, which it
//! includes, so the tests reach into the cache.

use super::{BindGroupCache, KEEP_FRAMES};
use crate::fast::rounded_clip::{ClipOperation, Shape, record};
use crate::platform::wgpu::WgpuHeadlessRenderer;
use crate::scene::unbounded_scaled_content_mask;
use crate::{
    Bounds, ContentMask, DevicePixels, Path, PlatformHeadlessRenderer, Quad, ScaledPixels as S,
    Scene, ScenePath, Size, TransformationMatrix, hsla, point, px, size,
};

const VIEWPORT: Size<DevicePixels> = Size {
    width: DevicePixels(160),
    height: DevicePixels(120),
};

/// `quads` small quads in a grid and, with `paths`, two triangles that are
/// far apart.
fn scene(quads: usize, paths: bool) -> Scene {
    let mut scene = Scene::default();
    for index in 0..quads {
        let origin = point(
            S((index % 16) as f32 * 10.),
            S((index / 16 % 12) as f32 * 10.),
        );
        scene.insert_primitive(Quad {
            bounds: Bounds::new(origin, size(S(8.), S(8.))),
            content_mask: unbounded_scaled_content_mask(),
            local_content_mask: unbounded_scaled_content_mask(),
            background: hsla((index % 7) as f32 / 7., 0.6, 0.5, 1.).into(),
            ..Default::default()
        });
    }
    for (x, y) in [(20., 20.), (100., 60.)].into_iter().filter(|_| paths) {
        let mut path = Path::new(point(px(x), px(y)));
        path.line_to(point(px(x + 30.), px(y + 4.)));
        path.line_to(point(px(x + 8.), px(y + 26.)));
        let mut path = ScenePath::new(&path, 1., TransformationMatrix::unit());
        path.content_mask = ContentMask {
            bounds: Bounds::new(point(S(0.), S(0.)), size(S(160.), S(120.))),
        };
        path.color = hsla(0.3, 0.7, 0.4, 1.).into();
        scene.insert_primitive(path);
    }
    scene.finish();
    scene
}

fn render(renderer: &mut WgpuHeadlessRenderer, scene: &Scene) -> Vec<u8> {
    renderer
        .render_scene_to_image(scene, VIEWPORT)
        .expect("render")
        .into_raw()
}

/// Every instance bind group in the cache, and when a frame last used it.
fn instance_groups(cache: &BindGroupCache) -> Vec<(wgpu::BindGroup, u64)> {
    let storage = cache.instances.borrow();
    let texture = cache.instance_texture.borrow();
    storage
        .values()
        .flat_map(|ranges| ranges.values().cloned())
        .chain(texture.iter().map(|(_, entry)| entry.clone()))
        .collect()
}

#[test]
fn instance_bind_groups_reuse_expire_skip_empty_arrays_and_draw_new_renderer_images() {
    let (quads, paths, empty, big) = (
        scene(40, false),
        scene(40, true),
        scene(0, false),
        // More instance data than the first buffer holds.
        scene(50_000, false),
    );
    for texture in [false, true] {
        let Ok(mut renderer) = WgpuHeadlessRenderer::with_instance_texture(texture) else {
            eprintln!("skipping: no headless GPU adapter");
            return;
        };
        // Frame by frame: the scene, the bind groups it creates in each
        // transport (storage, texture), and the storage buffers that the
        // cache keeps bind groups for.
        for (frame, (scene, created, buffers)) in [
            (&quads, (1, 1), 1),
            (&quads, (0, 0), 1),
            // The quads keep their range. The two path arrays are new.
            (&paths, (2, 0), 1),
            (&paths, (0, 0), 1),
            (&empty, (0, 0), 1),
            (&empty, (0, 0), 1),
            // No frame used a bind group for `KEEP_FRAMES` frames.
            (&empty, (0, 0), 0),
            (&quads, (1, 1), 1),
            // The instance data grows into a new buffer or texture.
            (&big, (1, 1), 2),
            (&quads, (1, 0), 2),
            // The groups of the old buffer go, and its map with them.
            (&quads, (0, 0), 1),
            (&quads, (0, 0), 1),
        ]
        .into_iter()
        .enumerate()
        {
            let cache = |renderer: &WgpuHeadlessRenderer| -> Vec<_> {
                instance_groups(&renderer.core.fast_frame.bind_groups)
            };
            let before = cache(&renderer);
            let image = render(&mut renderer, scene);
            let mut fresh = WgpuHeadlessRenderer::with_instance_texture(false).expect("renderer");
            assert!(
                image == render(&mut fresh, scene),
                "frame {frame}: pixels differ"
            );

            let state = &renderer.core.fast_frame;
            let now = state.bind_groups.frame.get();
            let after = cache(&renderer);
            let used: Vec<_> = after.iter().filter(|(_, used)| *used == now).collect();
            let new = used
                .iter()
                .filter(|(group, _)| before.iter().all(|(old, _)| old != group))
                .count();
            let created = if texture { created.1 } else { created.0 };
            assert_eq!(new, created, "frame {frame}, texture {texture}: created");
            assert!(
                after.iter().all(|(_, used)| used + KEEP_FRAMES >= now),
                "frame {frame}: stale bind groups"
            );
            let kept = state.bind_groups.instances.borrow().len();
            assert_eq!(kept, if texture { 0 } else { buffers }, "frame {frame}");

            // An empty frame writes nothing and binds nothing.
            let empty_frame = std::ptr::eq(scene, &empty);
            assert_eq!(used.is_empty(), empty_frame, "frame {frame}: used");
            assert_eq!(
                state.instance_uploads == (0, 0),
                empty_frame,
                "frame {frame}: uploads {:?}",
                state.instance_uploads
            );
        }
        // After three empty frames, the texture slot is empty too.
        for _ in 0..=KEEP_FRAMES {
            render(&mut renderer, &empty);
        }
        assert!(instance_groups(&renderer.core.fast_frame.bind_groups).is_empty());
    }
}

/// Part of a scene: `clips` nested rounded clips in `rect`, each a pixel
/// inside the one before, a quad that fills the innermost one if `quad`, and
/// a triangle over the top left half of the innermost one less a pixel.
#[derive(Clone, Copy)]
struct Part {
    rect: [f32; 4],
    clips: usize,
    quad: bool,
}

/// An opaque background, and `parts` over it in order, with each triangle
/// turned by `turn` radians about its corner. A part's colours follow from
/// its place alone.
fn parts_scene(parts: &[Part], turn: f32) -> Scene {
    let mut scene = Scene::default();
    let full = Bounds::new(point(S(0.), S(0.)), size(S(160.), S(120.)));
    let fill = |scene: &mut Scene, bounds, hue| {
        scene.insert_primitive(Quad {
            bounds,
            content_mask: unbounded_scaled_content_mask(),
            local_content_mask: unbounded_scaled_content_mask(),
            background: hsla(hue, 0.6, 0.5, 1.).into(),
            ..Default::default()
        })
    };
    fill(&mut scene, full, 0.1);
    for part in parts {
        let [x0, y0, x1, y1] = part.rect;
        let hue = (x0 + y0 * 1.7) / 400.;
        let mut inner = Bounds::from_corners(point(S(x0), S(y0)), point(S(x1), S(y1)));
        for _ in 0..part.clips {
            inner = inner.dilate(S(-1.));
            let radius = size(S(4.), S(3.));
            let radii = crate::Corners {
                top_left: radius,
                top_right: radius,
                bottom_right: radius,
                bottom_left: radius,
            };
            record(
                &mut scene,
                ClipOperation::Begin(Shape {
                    bounds: inner,
                    radii,
                }),
            );
        }
        if part.quad {
            fill(&mut scene, inner, 0.5 + hue);
        }
        let (o, e) = (inner.origin, inner.bottom_right());
        let mut path = Path::new(point(px(o.x.0 + 1.), px(o.y.0 + 1.)));
        path.line_to(point(px(e.x.0 - 1.), px(o.y.0 + 1.)));
        path.line_to(point(px(o.x.0 + 1.), px(e.y.0 - 1.)));
        let corner = point(S(o.x.0 + 1.), S(o.y.0 + 1.));
        let turned = TransformationMatrix::unit()
            .translate(corner)
            .rotate(crate::Radians(turn))
            .translate(point(S(-corner.x.0), S(-corner.y.0)));
        let mut path = ScenePath::new(&path, 1., turned);
        path.content_mask = ContentMask { bounds: full };
        path.color = hsla(hue, 0.7, 0.4, 1.).into();
        scene.insert_primitive(path);
        for _ in 0..part.clips {
            record(&mut scene, ClipOperation::End);
        }
    }
    scene.finish();
    scene
}

/// `columns` by `rows` parts that fill the viewport two pixels apart.
fn grid(columns: usize, rows: usize, clips: fn(usize) -> usize) -> Vec<Part> {
    let (w, h) = (160. / columns as f32, 120. / rows as f32);
    (0..columns * rows)
        .map(|i| {
            let (x, y) = ((i % columns) as f32 * w, (i / columns) as f32 * h);
            Part {
                rect: [x + 1., y + 1., x + w - 1., y + h - 1.],
                clips: clips(i),
                quad: true,
            }
        })
        .collect()
}

#[test]
fn path_batches_share_passes_across_rounded_clips_and_draw_each_part_as_drawn_alone() {
    let nested = |rect| Part {
        rect,
        clips: 2,
        quad: true,
    };
    let path = |rect| Part {
        rect,
        clips: 0,
        quad: false,
    };
    // (parts, path passes, probes as (part, x, y)): the probe pixels draw
    // as the part draws alone. Without probes the parts are apart, and
    // every pixel of a part's rectangle draws as the part draws alone.
    let cases: [(Vec<Part>, u64, &[(usize, usize, usize)]); 4] = [
        (grid(6, 4, |_| 1), 1, &[]),
        // More path batches than a group holds.
        (grid(10, 7, |_| 1), 2, &[]),
        // A path, a nested clip's path over a quad, and a path again.
        (
            vec![
                path([4., 4., 40., 40.]),
                nested([50., 50., 100., 110.]),
                path([110., 4., 150., 40.]),
            ],
            1,
            &[],
        ),
        // The same, one over the other: each path batch near the one
        // before starts a group.
        (
            vec![
                path([10., 10., 90., 90.]),
                nested([40., 20., 110., 100.]),
                path([60., 30., 100., 70.]),
            ],
            3,
            &[(0, 15, 15), (1, 100, 90), (1, 50, 35), (2, 65, 35)],
        ),
    ];
    let mut alone = WgpuHeadlessRenderer::with_instance_texture(false);
    for texture in [false, true] {
        let (Ok(mut renderer), Ok(alone)) = (
            WgpuHeadlessRenderer::with_instance_texture(texture),
            alone.as_mut(),
        ) else {
            eprintln!("skipping: no headless GPU adapter");
            return;
        };
        for (case, (parts, passes, probes)) in cases.iter().enumerate() {
            let image = render(&mut renderer, &parts_scene(parts, 0.));
            assert_eq!(
                renderer.core.fast_frame.path_passes, *passes,
                "case {case}, texture {texture}: path passes"
            );
            let at = |x: usize, y: usize| (y * 160 + x) * 4..(y * 160 + x) * 4 + 4;
            let mut expected = render(alone, &parts_scene(&[], 0.));
            for (index, part) in parts.iter().enumerate() {
                let drawn = render(alone, &parts_scene(&[*part], 0.));
                let [x0, y0, x1, y1] = part.rect;
                let (xs, ys) = (
                    x0 as usize..x1.ceil() as usize,
                    y0 as usize..y1.ceil() as usize,
                );
                for (_, x, y) in probes.iter().filter(|probe| probe.0 == index) {
                    assert!(
                        image[at(*x, *y)] == drawn[at(*x, *y)],
                        "case {case}: {x},{y}"
                    );
                }
                for (x, y) in xs.flat_map(|x| ys.clone().map(move |y| (x, y))) {
                    expected[at(x, y)].copy_from_slice(&drawn[at(x, y)]);
                }
            }
            assert!(
                !probes.is_empty() || image == expected,
                "case {case}, texture {texture}: pixels differ"
            );
        }
    }
}

#[test]
fn paths_placed_on_the_gpu_or_the_cpu_upload_once_and_draw_new_renderer_images() {
    let parts = grid(6, 4, |i| i % 2);
    for (texture, turn) in [(false, 0.), (false, 0.2), (true, 0.), (true, 0.2)] {
        let Ok(mut renderer) = WgpuHeadlessRenderer::with_instance_texture(texture) else {
            eprintln!("skipping: no headless GPU adapter");
            return;
        };
        let scene = parts_scene(&parts, turn);
        let mut fresh = WgpuHeadlessRenderer::with_instance_texture(false).expect("renderer");
        let image = render(&mut fresh, &scene);
        for frame in 0..3 {
            assert!(
                render(&mut renderer, &scene) == image,
                "frame {frame}: pixels differ"
            );
            let uploaded = renderer.core.fast_frame.paths.uploaded.bytes;
            assert_eq!(
                uploaded > 0,
                frame == 0,
                "frame {frame}, turn {turn}: {uploaded}"
            );
        }
    }
}
