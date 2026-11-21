//! A frame whose path batches are rasterized in groups, with fewer render
//! command encoders.
//!
//! Upstream's `draw_primitives_to_texture` gives every path batch two render
//! command encoders of its own: it ends the main encoder, rasterizes the
//! batch's paths into the cleared intermediate texture in a new encoder, and
//! begins a new main encoder to composite them. A frame with six path batches
//! (six sparklines) thus encodes thirteen render passes. Every encoder costs
//! the CPU a render pass descriptor, an encoder and its viewport, and on Apple
//! GPUs, which render in tiles, every restarted main pass stores the whole
//! drawable to memory and loads it back.
//!
//! Here, as in `gpui_wgpu`'s `fast::frame`, consecutive path batches that don't
//! come near each other share one rasterization pass, and the first group's
//! pass runs before the main pass begins, so a frame whose path batches don't
//! overlap is encoded in two passes. Each batch's pixels in the intermediate
//! texture are then the same as if it had been rasterized alone into the
//! cleared texture, so the image is the same as upstream's.
//!
//! Path triangles stay in a pool from one frame to the next (see
//! `crate::fast::resident_paths`): a frame uploads only the triangles that no
//! earlier frame drew, and draws each path from the pool with its own
//! `PathInstance`, which places the triangles on the GPU.

use std::{mem, ops::Range, ptr};

use crate::fast::resident_paths::ResidentPaths;
use crate::{Bounds, DevicePixels, PrimitiveBatch, ScaledPixels, Scene, ScenePath, Size};
use anyhow::{Context as _, Result};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVMetalTexture;
use objc2_foundation::NSRange;
use objc2_metal::{
    MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLDevice,
    MTLLoadAction, MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLResourceOptions, MTLStoreAction, MTLTexture,
};

use crate::platform::apple::metal_renderer::{
    InstanceBindings, InstanceBufferWriter, MetalRenderer, PathRasterizationInputIndex,
    new_command_encoder_for_texture,
};

/// How far apart, in device pixels, path batches must be to share the
/// intermediate texture. Rasterization is clipped to each path's bounds, and
/// the intermediate texture is sampled with linear filtering at texel
/// centers, so a pixel is plenty; two leave room for rounding.
const PATH_BATCH_MARGIN: f32 = 2.;

/// Past this many path batches in a group, checking that a batch overlaps
/// none of them costs more than the render passes it would save.
const MAX_GROUP_PATH_BATCHES: usize = 64;

/// The most vertices a path pool holds: 256 MiB of them.
const MAX_POOL_VERTICES: u32 = 1 << 24;

/// The bytes of a pool vertex.
const VERTEX_SIZE: usize = 16;

/// The path triangles a renderer keeps, in a buffer of `PathVertex`es.
#[derive(Default)]
pub(crate) struct PathPool {
    resident: ResidentPaths,
    buffer: Option<Retained<ProtocolObject<dyn MTLBuffer>>>,
}

impl PathPool {
    /// Starts a frame and uploads the triangles of the paths of `scene`, and
    /// of the scenes it clips, that the pool lacks. After an error the pool
    /// starts over: the next frame uploads all it draws.
    fn place(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        unified_memory: bool,
        scene: &Scene,
    ) -> Result<()> {
        let mut paths = Vec::new();
        scene_paths(scene, &mut paths);
        let placed = self.upload(device, unified_memory, &paths);
        if placed.is_err() {
            self.resident.reset();
            self.buffer = None;
        }
        placed
    }

    fn upload(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        unified_memory: bool,
        paths: &[&ScenePath],
    ) -> Result<()> {
        let upload = self.resident.place_paths(paths, MAX_POOL_VERTICES)?;
        if let Some(vertices) = upload.new_pool {
            let options = if unified_memory {
                MTLResourceOptions::StorageModeShared
                    | MTLResourceOptions::CPUCacheModeWriteCombined
            } else {
                MTLResourceOptions::StorageModeManaged
            };
            let length = vertices as usize * VERTEX_SIZE;
            self.buffer = Some(
                device
                    .newBufferWithLength_options(length, options)
                    .with_context(|| format!("allocating a {length}-byte path pool"))?,
            );
        }
        if upload.vertices.is_empty() {
            return Ok(());
        }
        let buffer = self.buffer.as_ref().context("no path pool to upload to")?;
        let offset = upload.first as usize * VERTEX_SIZE;
        let length = mem::size_of_val(upload.vertices);
        // SAFETY: The pool holds the `vertices` slots from `first`, which no
        // frame drew from, and `PathVertex<Pixels>` is plain `f32` data.
        unsafe {
            ptr::copy_nonoverlapping(
                upload.vertices.as_ptr().cast::<u8>(),
                buffer.contents().as_ptr().cast::<u8>().add(offset),
                length,
            );
        }
        if !unified_memory {
            buffer.didModifyRange(NSRange {
                location: offset,
                length,
            });
        }
        Ok(())
    }

    fn range(&self, path: &ScenePath) -> Range<u32> {
        self.resident.range(&path.vertices)
    }
}

/// The paths of `scene` and of the scenes it clips with rounded clips.
fn scene_paths<'a>(scene: &'a Scene, paths: &mut Vec<&'a ScenePath>) {
    paths.extend(&scene.paths);
    for frame in &scene.layers.frames {
        if let Some(child) = frame.content.scene().filter(|_| frame.tile_size == 0) {
            scene_paths(child, paths);
        }
    }
}

/// A non-empty `PrimitiveBatch::Paths`: its paths, and the bounds everything
/// it draws stays within.
struct PathBatch {
    paths: Range<usize>,
    bounds: Bounds<ScaledPixels>,
    /// For the first batch of a group, the paths of the whole group,
    /// rasterized together before the batch is drawn.
    group: Option<Range<usize>>,
}

/// Forwarded to by `MetalRenderer::draw_primitives_to_texture`. Places the
/// frame's path triangles, then encodes the frame and returns its command
/// buffer.
pub(crate) fn draw_primitives_to_texture(
    renderer: &mut MetalRenderer,
    scene: &Scene,
    instance_bindings: &InstanceBindings,
    writer: &mut InstanceBufferWriter,
    texture: &ProtocolObject<dyn MTLTexture>,
    viewport_size: Size<DevicePixels>,
    surface_textures: &mut Vec<CFRetained<CVMetalTexture>>,
) -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>> {
    renderer
        .path_pool
        .place(&renderer.device, renderer.is_unified_memory, scene)?;
    if crate::platform::apple::fast::rounded_clip::has_groups(scene) {
        return crate::platform::apple::fast::rounded_clip::draw(
            renderer,
            scene,
            instance_bindings,
            writer,
            texture,
            viewport_size,
            surface_textures,
        );
    }
    let path_batches = plan_paths(scene);

    let command_queue = renderer.command_queue.clone();
    let command_buffer = command_queue
        .commandBuffer()
        .context("creating command buffer")?;
    let alpha = if renderer.opaque { 1. } else { 0. };

    // The first group is rasterized before the main pass, which saves ending
    // the main pass for it.
    let mut rasterized = match path_batches.first().and_then(|first| first.group.clone()) {
        Some(group) => rasterize_paths(
            renderer,
            &scene.paths[group],
            writer,
            viewport_size,
            &command_buffer,
        )?,
        None => false,
    };

    let mut command_encoder = new_command_encoder_for_texture(
        &command_buffer,
        texture,
        viewport_size,
        Some(MTLClearColor {
            red: 0.,
            green: 0.,
            blue: 0.,
            alpha,
        }),
    )?;
    let mut path_batches = path_batches.iter().enumerate();

    for batch in scene.batches() {
        match batch {
            PrimitiveBatch::Shadows(range) => {
                renderer.draw_shadows(range, instance_bindings, viewport_size, &command_encoder)
            }
            PrimitiveBatch::Quads(range) => {
                renderer.draw_quads(range, instance_bindings, viewport_size, &command_encoder)
            }
            PrimitiveBatch::Paths(range) => {
                if range.is_empty() {
                    continue;
                }
                let Some((index, path_batch)) = path_batches.next() else {
                    continue;
                };
                if index > 0
                    && let Some(group) = path_batch.group.clone()
                {
                    command_encoder.endEncoding();
                    rasterized = rasterize_paths(
                        renderer,
                        &scene.paths[group],
                        writer,
                        viewport_size,
                        &command_buffer,
                    )?;
                    command_encoder = new_command_encoder_for_texture(
                        &command_buffer,
                        texture,
                        viewport_size,
                        None,
                    )?;
                }
                // A batch without triangles left its bounds in the cleared
                // texture transparent: compositing them draws nothing.
                let paths = &scene.paths[path_batch.paths.clone()];
                if !rasterized || !has_triangles(renderer, paths) {
                    continue;
                }
                if let Err(error) = renderer.draw_paths_from_intermediate(
                    &scene.paths[range],
                    writer,
                    viewport_size,
                    &command_encoder,
                ) {
                    command_encoder.endEncoding();
                    return Err(error);
                }
            }
            PrimitiveBatch::Underlines(range) => {
                renderer.draw_underlines(range, instance_bindings, viewport_size, &command_encoder)
            }
            PrimitiveBatch::MonochromeSprites { texture_id, range } => renderer
                .draw_monochrome_sprites(
                    texture_id,
                    range,
                    instance_bindings,
                    viewport_size,
                    &command_encoder,
                ),
            PrimitiveBatch::PolychromeSprites { texture_id, range } => renderer
                .draw_polychrome_sprites(
                    texture_id,
                    range,
                    scene.nearest_image_sampling,
                    instance_bindings,
                    viewport_size,
                    &command_encoder,
                ),
            PrimitiveBatch::Surfaces(range) => {
                if let Err(error) = renderer.draw_surfaces(
                    &scene.surfaces[range.clone()],
                    range.start,
                    instance_bindings,
                    viewport_size,
                    &command_encoder,
                    surface_textures,
                ) {
                    command_encoder.endEncoding();
                    return Err(error);
                }
            }
            PrimitiveBatch::SubpixelSprites { .. } => {}
        }
    }

    command_encoder.endEncoding();

    Ok(command_buffer)
}

/// Groups the scene's path batches, in the order of the scene's batches.
fn plan_paths(scene: &Scene) -> Vec<PathBatch> {
    let mut path_batches: Vec<PathBatch> = Vec::new();
    let mut group_start = 0;
    for batch in scene.batches() {
        let PrimitiveBatch::Paths(range) = batch else {
            continue;
        };
        let paths = &scene.paths[range.clone()];
        let Some(first_path) = paths.first() else {
            continue;
        };

        let mut union = first_path.clipped_bounds();
        for path in paths {
            union = union.union(&path.clipped_bounds());
        }

        let near = union.dilate(ScaledPixels(PATH_BATCH_MARGIN));
        let group = &path_batches[group_start..];
        if group.is_empty()
            || group.len() >= MAX_GROUP_PATH_BATCHES
            || group.iter().any(|batch| near.intersects(&batch.bounds))
        {
            close_group(&mut path_batches[group_start..]);
            group_start = path_batches.len();
        }
        path_batches.push(PathBatch {
            paths: range,
            bounds: union,
            group: None,
        });
    }
    close_group(&mut path_batches[group_start..]);
    path_batches
}

/// Gives the first batch of `group` the paths of all of it.
fn close_group(group: &mut [PathBatch]) {
    if let Some(end) = group.last().map(|last| last.paths.end)
        && let Some(first) = group.first_mut()
    {
        first.group = Some(first.paths.start..end);
    }
}

/// Whether any of `paths` has triangles in the pool.
fn has_triangles(renderer: &MetalRenderer, paths: &[ScenePath]) -> bool {
    paths
        .iter()
        .any(|path| !renderer.path_pool.range(path).is_empty())
}

/// Rasterizes `paths` into the cleared intermediate texture, in an encoder of
/// its own, as upstream's `draw_paths_to_intermediate` does for a batch: one
/// draw a path, of its triangles in the pool. Returns false if there is
/// nothing to rasterize.
pub(crate) fn rasterize_paths(
    renderer: &MetalRenderer,
    paths: &[ScenePath],
    writer: &mut InstanceBufferWriter,
    viewport_size: Size<DevicePixels>,
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
) -> Result<bool> {
    let Some(pool) = renderer.path_pool.buffer.as_ref() else {
        return Ok(false);
    };
    if !has_triangles(renderer, paths) {
        return Ok(false);
    }
    let intermediate_texture = renderer
        .path_intermediate_texture
        .as_ref()
        .context("missing path intermediate texture")?;
    let instances = writer.write_iter(
        paths
            .iter()
            .map(|path| renderer.path_pool.resident.instance(path)),
    )?;

    let render_pass_descriptor = MTLRenderPassDescriptor::new();
    // SAFETY: Index zero is within the render pass's color attachment array.
    let color_attachment = unsafe {
        render_pass_descriptor
            .colorAttachments()
            .objectAtIndexedSubscript(0)
    };
    color_attachment.setLoadAction(MTLLoadAction::Clear);
    color_attachment.setClearColor(MTLClearColor {
        red: 0.,
        green: 0.,
        blue: 0.,
        alpha: 0.,
    });

    if let Some(msaa_texture) = &renderer.path_intermediate_msaa_texture {
        color_attachment.setTexture(Some(msaa_texture));
        color_attachment.setResolveTexture(Some(intermediate_texture));
        color_attachment.setStoreAction(MTLStoreAction::MultisampleResolve);
    } else {
        color_attachment.setTexture(Some(intermediate_texture));
        color_attachment.setStoreAction(MTLStoreAction::Store);
    }

    let command_encoder = command_buffer
        .renderCommandEncoderWithDescriptor(&render_pass_descriptor)
        .context("creating path render command encoder")?;
    command_encoder.setRenderPipelineState(&renderer.paths_rasterization_pipeline_state);
    // SAFETY: The pool holds every drawn range of triangles, and the instance
    // binding holds one `PathInstance` a path, at an aligned offset. Metal
    // retains both buffers, and `writer.finish` publishes CPU writes before
    // submission. The viewport bytes are copied from a live value into the
    // matching shader slot.
    unsafe {
        command_encoder.setVertexBuffer_offset_atIndex(
            Some(pool),
            0,
            PathRasterizationInputIndex::Vertices as usize,
        );
        command_encoder.setVertexBytes_length_atIndex(
            ptr::NonNull::from(&viewport_size).cast(),
            mem::size_of_val(&viewport_size),
            PathRasterizationInputIndex::ViewportSize as usize,
        );
        command_encoder.setVertexBuffer_offset_atIndex(
            Some(&instances.buffer),
            instances.offset,
            PathRasterizationInputIndex::Paths as usize,
        );
        command_encoder.setFragmentBuffer_offset_atIndex(
            Some(&instances.buffer),
            instances.offset,
            PathRasterizationInputIndex::Paths as usize,
        );
        for (index, path) in paths.iter().enumerate() {
            let vertices = renderer.path_pool.range(path);
            if !vertices.is_empty() {
                command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                    MTLPrimitiveType::Triangle,
                    vertices.start as usize,
                    vertices.len(),
                    1,
                    index,
                );
            }
        }
    }
    command_encoder.endEncoding();
    Ok(true)
}
