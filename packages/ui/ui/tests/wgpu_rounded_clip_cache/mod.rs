//! The rounded clip cache of the wgpu renderer: frames that keep their clips
//! write and create no GPU object, frames that outgrow it make new objects and
//! write them in full, and in both instance transports each frame draws the
//! image that a new storage-transport renderer draws. Also the slot 3 binding
//! of `PassState`.
//!
//! A unit test module of `platform::wgpu::fast::rounded_clip`, which it
//! includes, so the tests reach into the renderer.

use super::Cache;
use crate::fast::rounded_clip::{ClipOperation, Shape, record};
use crate::platform::wgpu::WgpuHeadlessRenderer;
use crate::platform::wgpu::fast::pass_state::PassState;
use crate::scene::unbounded_scaled_content_mask;
use crate::{
    Bounds, ContentMask, Corners, DevicePixels, Path, PlatformHeadlessRenderer, Quad,
    ScaledPixels as S, Scene, ScenePath, Size, TransformationMatrix, hsla, point, px, size,
};

const VIEWPORT: Size<DevicePixels> = Size {
    width: DevicePixels(160),
    height: DevicePixels(120),
};

fn quad(scene: &mut Scene, bounds: Bounds<S>, hue: f32) {
    scene.insert_primitive(Quad {
        bounds,
        content_mask: unbounded_scaled_content_mask(),
        local_content_mask: unbounded_scaled_content_mask(),
        background: hsla(hue, 0.6, 0.5, 1.).into(),
        ..Default::default()
    });
}

fn triangle(scene: &mut Scene, origin: crate::Point<f32>, hue: f32) {
    let mut path = Path::new(point(px(origin.x), px(origin.y)));
    path.line_to(point(px(origin.x + 14.), px(origin.y + 2.)));
    path.line_to(point(px(origin.x + 4.), px(origin.y + 12.)));
    let mut path = ScenePath::new(&path, 1., TransformationMatrix::unit());
    path.content_mask = ContentMask {
        bounds: Bounds::new(point(S(0.), S(0.)), size(S(160.), S(120.))),
    };
    path.color = hsla(hue, 0.7, 0.4, 1.).into();
    scene.insert_primitive(path);
}

/// `clips` rounded clips at `shift`, every other one with a nested
/// clip. Each clip holds a quad between two overlapping paths, so its
/// second path batch rasterizes after the main pass has begun.
fn scene(clips: usize, shift: f32) -> Scene {
    let mut scene = Scene::default();
    quad(
        &mut scene,
        Bounds::new(point(S(0.), S(0.)), size(S(160.), S(120.))),
        0.1,
    );
    for index in 0..clips {
        let origin = point(
            S((index % 8) as f32 * 20. + shift),
            S((index / 8) as f32 * 30.),
        );
        let bounds = Bounds::new(origin, size(S(18.), S(28.)));
        let radius = Size::new(S(6.), S(4. + (index % 3) as f32));
        let radii = Corners {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        };
        record(&mut scene, ClipOperation::Begin(Shape { bounds, radii }));
        if index % 2 == 0 {
            let inner = Bounds::new(origin + point(S(2.), S(2.)), size(S(14.), S(24.)));
            record(
                &mut scene,
                ClipOperation::Begin(Shape {
                    bounds: inner,
                    radii,
                }),
            );
        }
        let at = point(origin.x.0 + 1., origin.y.0 + 3.);
        triangle(&mut scene, at, 0.3);
        quad(&mut scene, bounds, 0.6);
        triangle(&mut scene, at, 0.9);
        if index % 2 == 0 {
            record(&mut scene, ClipOperation::End);
        }
        record(&mut scene, ClipOperation::End);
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

fn cache(renderer: &WgpuHeadlessRenderer) -> &Cache {
    &renderer.core.fast_frame.rounded_clips
}

#[test]
fn cache_keeps_objects_skips_same_writes_grows_and_draws_new_renderer_images() {
    for texture in [false, true] {
        let Ok(mut renderer) = WgpuHeadlessRenderer::with_instance_texture(texture) else {
            eprintln!("skipping: no headless GPU adapter");
            return;
        };
        let fresh = |scene: &Scene| {
            let mut renderer =
                WgpuHeadlessRenderer::with_instance_texture(false).expect("renderer");
            render(&mut renderer, scene)
        };
        let (small, moved, none, large) =
            (scene(3, 0.), scene(3, 1.5), scene(0, 0.), scene(30, 0.));
        let first = fresh(&small);
        // The inner clip cuts the corner of the first quad.
        let pixel = |image: &[u8], x: usize, y: usize| image[(y * 160 + x) * 4..][..4].to_vec();
        assert_eq!(pixel(&first, 2, 2), pixel(&first, 100, 100));
        assert_ne!(pixel(&first, 9, 20), pixel(&first, 100, 100));

        // Frame by frame: the scene, the image it draws, whether it
        // keeps the GPU objects of the frame before, and the writes.
        let mut objects = None;
        for (frame, (scene, image, kept, writes)) in [
            (&small, first.clone(), true, 2),
            (&small, first.clone(), true, 2),
            (&small, first.clone(), true, 2),
            (&none, fresh(&none), true, 2),
            (&small, first.clone(), true, 2),
            (&moved, fresh(&moved), true, 3),
            (&large, fresh(&large), false, 5),
            (&small, first.clone(), true, 7),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                render(&mut renderer, scene) == image,
                "frame {frame}: pixels differ"
            );
            let gpu = cache(&renderer).gpu.clone().expect("rounded clip objects");
            let before = objects.replace(gpu.clone());
            assert_eq!(
                before.is_none_or(|before| before == gpu),
                kept,
                "frame {frame}"
            );
            assert_eq!(cache(&renderer).writes, writes, "frame {frame}: writes");
        }
    }
}

#[test]
fn pass_state_binds_slot_three_only_when_its_group_offset_or_pipeline_changes() {
    let Ok(mut renderer) = WgpuHeadlessRenderer::with_instance_texture(false) else {
        eprintln!("skipping: no headless GPU adapter");
        return;
    };
    render(&mut renderer, &scene(2, 0.));
    let clips = cache(&renderer)
        .gpu
        .clone()
        .expect("rounded clip objects")
        .3;
    let resources = renderer.core.resources();
    let stride = resources
        .device
        .limits()
        .min_uniform_buffer_offset_alignment
        .max(16);
    let unmasked = &resources.bind_group_layouts.fast_rounded_clip.unmasked;
    let target = resources.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: renderer.core.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut encoder = resources.device.create_command_encoder(&Default::default());
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &view,
            resolve_target: None,
            ops: wgpu::Operations::default(),
            depth_slice: None,
        })],
        ..Default::default()
    });
    let mut bound = PassState::default();
    let (quads, sprites) = (
        &resources.pipelines.quads,
        &resources.pipelines.poly_sprites,
    );
    // Each step sets the pipeline and then slot 3, as a draw does: the
    // pipeline, the group, its offset, whether to forget first, and whether
    // the pass binds the group. Two batches of one pipeline and one clip
    // bind it once, and the next pipeline binds it again.
    for (step, (pipeline, group, offset, forget, binds)) in [
        (quads, &clips, 0, false, true),
        (quads, &clips, 0, false, false),
        (quads, &clips, stride, false, true),
        (quads, &clips, stride, false, false),
        (sprites, &clips, stride, false, true),
        (sprites, unmasked, 0, false, true),
        (sprites, unmasked, 0, false, false),
        (sprites, unmasked, 0, true, true),
        (sprites, &clips, 0, false, true),
    ]
    .into_iter()
    .enumerate()
    {
        if forget {
            bound.forget();
        }
        bound.set_pipeline(&mut pass, pipeline);
        assert_eq!(
            bound.set_bind_group_dynamic(&mut pass, 3, group, offset),
            binds,
            "step {step}"
        );
        assert!(bound.bind_groups[3] == Some((group.clone(), Some(offset))));
    }
    bound.set_bind_group(&mut pass, 0, &resources.globals_bind_group);
    assert!(bound.bind_groups[0] == Some((resources.globals_bind_group.clone(), None)));
    drop(pass);
    resources.queue.submit([encoder.finish()]);
}
