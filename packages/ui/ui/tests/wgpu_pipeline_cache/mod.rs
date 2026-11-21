use super::WgpuHeadlessRenderer;
use crate::{
    Bounds, ContentMask, DevicePixels, PlatformHeadlessRenderer, Quad, ScaledPixels, Scene,
    WgpuContext, point, rgb, size,
};
use std::sync::Arc;
use wgpu::TextureFormat;

fn render(renderer: &mut WgpuHeadlessRenderer, color: u32, edge: i32) -> Vec<u8> {
    let bounds = Bounds::new(
        point(ScaledPixels(0.), ScaledPixels(0.)),
        size(ScaledPixels(edge as f32), ScaledPixels(edge as f32)),
    );
    let mask = ContentMask { bounds };
    let mut scene = Scene::default();
    scene.insert_primitive(Quad {
        bounds,
        background: rgb(color).into(),
        content_mask: mask,
        local_content_mask: mask,
        ..Quad::default()
    });
    scene.finish();
    renderer
        .render_scene_to_image(&scene, size(DevicePixels(edge), DevicePixels(edge)))
        .unwrap()
        .into_raw()
}

#[test]
fn headless_pipeline_cache_isolates_windows_formats_and_devices() -> anyhow::Result<()> {
    let (context, format) = WgpuContext::create_headless()?;
    let old_device = Arc::downgrade(&context.device);
    let old_cache = Arc::downgrade(&context.headless_pipelines);
    let mut first = WgpuHeadlessRenderer::with_context(context.clone(), format, false);
    assert_eq!(context.headless_pipelines.lock().len(), 1);
    let mut second = WgpuHeadlessRenderer::with_context(context.clone(), format, false);
    assert_eq!(context.headless_pipelines.lock().len(), 1);
    let first_gpu = &first.core.resources;
    let second_gpu = &second.core.resources;
    assert_eq!(first_gpu.pipelines.quads, second_gpu.pipelines.quads);
    assert_eq!(
        first_gpu.bind_group_layouts.globals,
        second_gpu.bind_group_layouts.globals
    );
    assert_ne!(first_gpu.globals_buffer, second_gpu.globals_buffer);
    assert_ne!(first_gpu.globals_bind_group, second_gpu.globals_bind_group);
    assert!(!Arc::ptr_eq(&first.core.atlas, &second.core.atlas));

    let mut textured = WgpuHeadlessRenderer::with_context(context.clone(), format, true);
    assert_eq!(context.headless_pipelines.lock().len(), 2);
    assert_ne!(
        first.core.resources.pipelines.quads,
        textured.core.resources.pipelines.quads
    );
    let mut srgb =
        WgpuHeadlessRenderer::with_context(context.clone(), format.add_srgb_suffix(), false);
    assert_eq!(context.headless_pipelines.lock().len(), 3);
    assert_ne!(
        first.core.resources.pipelines.quads,
        srgb.core.resources.pipelines.quads
    );

    let scenes = [(0xd04020, 17), (0x1060e0, 23)];
    let reference: Vec<_> = scenes
        .into_iter()
        .map(|(color, edge)| {
            let (fresh, fresh_format) = WgpuContext::create_headless()?;
            assert_eq!(fresh.headless_pipelines.lock().len(), 0);
            let mut renderer = WgpuHeadlessRenderer::with_context(fresh, fresh_format, false);
            Ok(render(&mut renderer, color, edge))
        })
        .collect::<anyhow::Result<_>>()?;
    assert_eq!(&reference[0][..4], &[208, 64, 32, 255]);
    assert_eq!(&reference[1][..4], &[16, 96, 224, 255]);
    for _ in 0..48 {
        assert_eq!(render(&mut first, scenes[0].0, scenes[0].1), reference[0]);
        assert_eq!(render(&mut second, scenes[1].0, scenes[1].1), reference[1]);
    }
    assert_eq!(
        render(&mut textured, scenes[0].0, scenes[0].1),
        reference[0]
    );
    assert_ne!(
        &render(&mut srgb, scenes[0].0, scenes[0].1)[..4],
        &reference[0][..4]
    );
    assert_ne!(
        first.render_target.as_ref().unwrap().texture,
        second.render_target.as_ref().unwrap().texture,
    );
    assert!(matches!(
        format,
        TextureFormat::Rgba8Unorm | TextureFormat::Bgra8Unorm
    ));

    drop((first, second, textured, srgb, context));
    assert!(old_device.upgrade().is_none());
    assert!(old_cache.upgrade().is_none());
    let (fresh, fresh_format) = WgpuContext::create_headless()?;
    assert!(fresh.headless_pipelines.lock().is_empty());
    let mut renderer = WgpuHeadlessRenderer::with_context(fresh, fresh_format, false);
    assert_eq!(
        render(&mut renderer, scenes[0].0, scenes[0].1),
        reference[0]
    );
    Ok(())
}
