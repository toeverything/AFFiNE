//! The instance bind groups of the wgpu renderer's frames: a frame that
//! repeats the one before creates none, a bind group that no frame used for
//! `KEEP_FRAMES` frames goes with the map of its buffer, empty arrays and
//! empty frames take no space, no write and no bind group, and in both
//! instance transports each frame draws the image that a new renderer draws.
//!
//! A unit test module of `platform::wgpu::fast::bind_groups`, which it
//! includes, so the tests reach into the cache.

use super::{BindGroupCache, KEEP_FRAMES};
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
