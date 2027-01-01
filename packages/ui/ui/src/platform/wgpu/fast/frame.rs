//! A frame recorded with one instance upload, reused bind groups and the
//! paths of batches that don't overlap rasterized in one pass.
//!
//! Upstream records a frame like this:
//!
//! - six `Queue::write_buffer` calls, one per primitive kind, each with a bind
//!   group created for it;
//! - per sprite batch, a new texture bind group for its atlas texture;
//! - per batch, `set_pipeline` and every bind group again;
//! - per path batch, the main render pass ends, a pass rasterizes the batch's
//!   paths into the intermediate texture, a new main pass begins, and the
//!   batch's vertices and sprites get a `write_buffer` and a bind group each.
//!
//! On native backends every `write_buffer` allocates a staging buffer, and
//! wgpu-core encodes every render pass into a command buffer of its own, which
//! the driver has to begin, submit and later reset: those, not the draws, are
//! most of the renderer's CPU time. A frame with six path batches (six
//! sparklines) had thirteen render passes.
//!
//! With storage buffers all of the frame's instance data, path instances and
//! sprites included, goes through one staging buffer, while path triangles
//! stay on the GPU from frame to frame ([`PathGeometry`]); bind groups are
//! kept by [`BindGroupCache`]; pass state is set only when it changes; and path
//! batches are rasterized in groups: consecutive batches that don't come near
//! each other, in any rounded clips, share one rasterization pass, the first
//! group's before the main pass begins. Each batch's pixels in the
//! intermediate texture are then the same as if it had been rasterized alone
//! into the cleared texture, so the image is the same. A frame whose path batches don't overlap is drawn in two
//! passes; one whose batches all overlap still saves a pass, and every
//! `write_buffer` and bind group of its paths.
//!
//! The recording borrows the GPU objects it draws with through
//! [`FrameHost`], so the pixel tests' surfaceless harness records frames
//! through this same code as the on-screen renderer.

use std::ops::Range;

use crate::path::PathInstance;
use crate::{AtlasTextureId, Bounds, PrimitiveBatch, ScaledPixels, Scene, ScenePath};
use anyhow::{Context as _, Result};

use crate::platform::wgpu::WgpuAtlas;
use crate::platform::wgpu::fast::bind_groups::BindGroupCache;
use crate::platform::wgpu::fast::globals::UploadedGlobals;
use crate::platform::wgpu::fast::pass_state::PassState;
use crate::platform::wgpu::fast::path_geometry::PathGeometry;
use crate::platform::wgpu::wgpu_renderer::{
    InstanceData, PathSprite, WgpuBindGroupLayouts, WgpuPipelines, WgpuRendererCore,
};

/// How far apart, in device pixels, path batches must be to share the
/// intermediate texture. Rasterization is clipped to each path's bounds, and
/// the intermediate texture is sampled with linear filtering at texel
/// centers, so a pixel is plenty; two leave room for rounding.
const PATH_BATCH_MARGIN: f32 = 2.;

/// Past this many path batches in a group, checking that a batch overlaps
/// none of them costs more than the render passes it would save.
const MAX_GROUP_PATH_BATCHES: usize = 64;

/// The renderer's state that outlives a frame.
#[derive(Default)]
pub(crate) struct FrameState {
    pub(crate) bind_groups: BindGroupCache,
    pub(crate) globals: UploadedGlobals,
    /// The path triangles kept on the GPU.
    pub(crate) paths: PathGeometry,
    pub(crate) rounded_clips: crate::platform::wgpu::fast::rounded_clip::Cache,
    /// What the last frame wrote to the instance data, in bytes and calls.
    pub(crate) instance_uploads: (u64, u64),
    /// The path rasterization passes of the last frame.
    pub(crate) path_passes: u64,
    instances: Vec<PathInstance>,
    sprites: Vec<PathSprite>,
    path_batches: Vec<PathBatch>,
    offsets: Vec<u64>,
    steps: Vec<DrawStep>,
    clip_stack: Vec<crate::platform::wgpu::fast::rounded_clip::Clip>,
}

/// The GPU objects a frame is recorded with, borrowed from whoever owns them:
/// the on-screen renderer, or the pixel tests' surfaceless harness.
pub(crate) struct FrameTarget<'a> {
    pub(crate) device: &'a wgpu::Device,
    pub(crate) queue: &'a wgpu::Queue,
    pub(crate) pipelines: &'a WgpuPipelines,
    pub(crate) bind_group_layouts: &'a WgpuBindGroupLayouts,
    pub(crate) atlas: &'a WgpuAtlas,
    pub(crate) atlas_sampler: &'a wgpu::Sampler,
    pub(crate) atlas_sampler_nearest: &'a wgpu::Sampler,
    pub(crate) globals_bind_group: &'a wgpu::BindGroup,
    pub(crate) path_globals_bind_group: &'a wgpu::BindGroup,
    pub(crate) path_intermediate_view: Option<&'a wgpu::TextureView>,
    pub(crate) path_msaa_view: Option<&'a wgpu::TextureView>,
    pub(crate) instance_data: InstanceSource<'a>,
    /// The buffer behind the globals bind groups, and where in it the gamma
    /// parameters are, for tile globals to share them.
    pub(crate) globals_buffer: &'a wgpu::Buffer,
    pub(crate) gamma_offset: u64,
    pub(crate) gamma_size: u64,
    /// The format of the frame's texture, which tiles share.
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) path_sample_count: u32,
    pub(crate) premultiplied_alpha: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum InstanceSource<'a> {
    Storage(&'a wgpu::Buffer),
    Texture(&'a wgpu::TextureView),
}

/// The owner of the GPU objects a frame is recorded with.
pub(crate) trait FrameHost {
    fn frame_state(&mut self) -> &mut FrameState;
    /// The alignment of each array in the instance buffer.
    fn instance_data_alignment(&self) -> u64;
    /// Makes the instance buffer hold at least `size` bytes.
    fn reserve_instance_data(&mut self, size: u64) -> Result<()>;
    fn target(&self) -> Result<FrameTarget<'_>>;
    /// Writes `data` at byte `offset` of the instance texture, if the host
    /// has one, and returns the `write_texture` calls.
    fn write_instance_texture(&self, offset: u64, data: &[u8]) -> usize;
}

impl FrameHost for WgpuRendererCore {
    fn write_instance_texture(&self, offset: u64, data: &[u8]) -> usize {
        WgpuRendererCore::write_instance_texture(self.resources(), offset, data)
    }

    fn frame_state(&mut self) -> &mut FrameState {
        &mut self.fast_frame
    }

    fn instance_data_alignment(&self) -> u64 {
        self.instance_data_alignment.max(1)
    }

    fn reserve_instance_data(&mut self, size: u64) -> Result<()> {
        if size > self.instance_data_capacity {
            self.grow_instance_data(size)?;
        }
        Ok(())
    }

    fn target(&self) -> Result<FrameTarget<'_>> {
        let resources = self.resources();
        let instance_data = match &resources.instance_data {
            InstanceData::Storage(buffer) => InstanceSource::Storage(buffer),
            InstanceData::Texture { view, .. } => InstanceSource::Texture(view),
        };
        Ok(FrameTarget {
            device: &resources.device,
            queue: &resources.queue,
            pipelines: &resources.pipelines,
            bind_group_layouts: &resources.bind_group_layouts,
            atlas: &self.atlas,
            atlas_sampler: &resources.atlas_sampler,
            atlas_sampler_nearest: &resources.atlas_sampler_nearest,
            globals_bind_group: &resources.globals_bind_group,
            path_globals_bind_group: &resources.path_globals_bind_group,
            path_intermediate_view: resources.path_intermediate_view.as_ref(),
            path_msaa_view: resources.path_msaa_view.as_ref(),
            instance_data,
            globals_buffer: &resources.globals_buffer,
            gamma_offset: self.gamma_offset,
            gamma_size: size_of::<crate::platform::wgpu::wgpu_renderer::GammaParams>() as u64,
            format: self.target_format,
            path_sample_count: self.rendering_params.path_sample_count,
            premultiplied_alpha: self.fast_frame.globals.premultiplied_alpha(),
        })
    }
}

/// A non-empty `PrimitiveBatch::Paths`: its paths and sprites in the
/// frame's path uploads, and the bounds everything it draws stays within.
pub(crate) struct PathBatch {
    paths: Range<u32>,
    sprites: Range<u32>,
    bounds: Bounds<ScaledPixels>,
    /// The paths of the batch's group, rasterized together before the first
    /// batch of the group is drawn.
    group: Range<u32>,
}

/// Where one scene's primitives landed in the instance buffer.
pub(crate) struct SceneUpload {
    quads: InstanceBinding,
    shadows: InstanceBinding,
    underlines: InstanceBinding,
    monochrome_sprites: InstanceBinding,
    subpixel_sprites: InstanceBinding,
    polychrome_sprites: InstanceBinding,
}

/// An empty array has no bind group: nothing draws from it.
struct InstanceBinding {
    group: Option<wgpu::BindGroup>,
    first: u32,
}

/// Where the frame's path instances and sprites, those of every scene it
/// draws, landed in the instance buffer.
pub(crate) struct PathUpload {
    instances: InstanceBinding,
    sprites: InstanceBinding,
}

/// A scene the frame draws, with the scenes of its rounded clips, in the
/// order it draws them.
struct PlannedScene<'a> {
    scene: &'a Scene,
    groups: Vec<usize>,
    nearest_image_sampling: bool,
}

pub(crate) struct DrawGraph<'a> {
    scenes: &'a [PlannedScene<'a>],
    uploads: &'a [SceneUpload],
    /// The path batches of every scene, in the order the frame draws them.
    path_batches: &'a [PathBatch],
}

/// Plans `scene` and its rounded clips in the order they draw, so that path
/// batches of different clips share groups too.
fn plan_scene<'a>(
    scene: &'a Scene,
    parent_nearest: bool,
    scenes: &mut Vec<PlannedScene<'a>>,
    paths: &mut Vec<&'a ScenePath>,
    sprites: &mut Vec<PathSprite>,
    path_batches: &mut Vec<PathBatch>,
    group_start: &mut usize,
) -> usize {
    let nearest = parent_nearest || scene.nearest_image_sampling;
    let mut groups = Vec::new();
    let clips = scene.layers.frames.iter().any(|frame| frame.tile_size == 0);
    let batches = (clips || !scene.paths.is_empty()).then(|| scene.batches());
    for batch in batches.into_iter().flatten() {
        match batch {
            PrimitiveBatch::PolychromeSprites { texture_id, range } => {
                let Some(frame) =
                    crate::platform::wgpu::fast::rounded_clip::group(scene, texture_id)
                else {
                    continue;
                };
                let child = frame.content.scene().expect("rounded clip content");
                for _ in range {
                    groups.push(plan_scene(
                        child,
                        nearest,
                        scenes,
                        paths,
                        sprites,
                        path_batches,
                        group_start,
                    ));
                }
            }
            PrimitiveBatch::Paths(range) => plan_paths(
                &scene.paths[range],
                paths,
                sprites,
                path_batches,
                group_start,
            ),
            _ => {}
        }
    }
    let index = scenes.len();
    scenes.push(PlannedScene {
        scene,
        groups,
        nearest_image_sampling: nearest,
    });
    index
}

/// Records `scene` into `frame_view`, cleared to `clear` first, and submits
/// it: both the windows' frames and the headless renderer's. The
/// storage-buffer and WebGL instance-texture transports share the scene
/// graph and path planning, including rounded clip scopes.
pub(crate) fn record_into(
    host: &mut impl FrameHost,
    scene: &Scene,
    frame_view: &wgpu::TextureView,
    clear: wgpu::Color,
) -> Result<wgpu::SubmissionIndex> {
    // The state is taken for the frame so that it can change while the host
    // lends out the GPU objects. The uploaded globals stay with the host,
    // which tells the frame's alpha mode by them.
    let mut state = std::mem::take(host.frame_state());
    std::mem::swap(&mut state.globals, &mut host.frame_state().globals);
    let result = record_with(host, &mut state, scene, frame_view, clear);
    std::mem::swap(&mut state.globals, &mut host.frame_state().globals);
    *host.frame_state() = state;
    result
}

fn record_with(
    host: &mut impl FrameHost,
    state: &mut FrameState,
    scene: &Scene,
    frame_view: &wgpu::TextureView,
    clear: wgpu::Color,
) -> Result<wgpu::SubmissionIndex> {
    state.bind_groups.begin_frame();

    let mut instances = std::mem::take(&mut state.instances);
    let mut sprites = std::mem::take(&mut state.sprites);
    let mut scenes = Vec::with_capacity(1);
    let mut paths = Vec::new();
    let mut path_batches = std::mem::take(&mut state.path_batches);
    let mut group_start = 0;
    plan_scene(
        scene,
        false,
        &mut scenes,
        &mut paths,
        &mut sprites,
        &mut path_batches,
        &mut group_start,
    );
    close_group(&mut path_batches[group_start..]);

    let result = host
        .target()
        .and_then(|target| state.paths.place(&target, &paths))
        .and_then(|()| {
            instances.extend(paths.iter().map(|path| state.paths.instance(path)));
            upload(host, state, &scenes, &instances, &sprites)
        })
        .with_context(|| {
            format!(
                "scene too large: {} paths, {} shadows, {} quads, {} underlines, {} monochrome sprites, {} subpixel sprites, {} polychrome sprites",
                scene.paths.len(),
                scene.shadows.len(),
                scene.quads.len(),
                scene.underlines.len(),
                scene.monochrome_sprites.len(),
                scene.subpixel_sprites.len(),
                scene.polychrome_sprites.len(),
            )
        })
        .and_then(|(uploads, paths)| {
            let target = host.target()?;
            let graph = DrawGraph {
                scenes: &scenes,
                uploads: &uploads,
                path_batches: &path_batches,
            };
            Ok(record(&target, state, frame_view, clear, &graph, &paths))
        });

    instances.clear();
    sprites.clear();
    path_batches.clear();
    state.instances = instances;
    state.sprites = sprites;
    state.path_batches = path_batches;
    result
}

/// Collects a path batch's paths and sprites, as upstream's
/// `draw_paths_to_intermediate` and `draw_paths_from_intermediate` draw
/// them, and closes the open group, from `group_start`, if they come near it.
fn plan_paths<'a>(
    paths: &'a [ScenePath],
    planned: &mut Vec<&'a ScenePath>,
    sprites: &mut Vec<PathSprite>,
    path_batches: &mut Vec<PathBatch>,
    group_start: &mut usize,
) {
    let Some(first_path) = paths.first() else {
        return;
    };
    let first = planned.len() as u32;
    let mut union = first_path.clipped_bounds();
    for path in paths {
        union = union.union(&path.clipped_bounds());
    }
    planned.extend(paths);

    let first_sprite = sprites.len() as u32;
    if paths.last().map(|p| &p.order) == Some(&first_path.order) {
        sprites.extend(paths.iter().map(|p| PathSprite {
            bounds: p.clipped_bounds(),
        }));
    } else {
        sprites.push(PathSprite { bounds: union });
    }

    let near = union.dilate(ScaledPixels(PATH_BATCH_MARGIN));
    let group = &path_batches[*group_start..];
    if group.len() >= MAX_GROUP_PATH_BATCHES
        || group.iter().any(|batch| near.intersects(&batch.bounds))
    {
        close_group(&mut path_batches[*group_start..]);
        *group_start = path_batches.len();
    }
    path_batches.push(PathBatch {
        paths: first..planned.len() as u32,
        sprites: first_sprite..sprites.len() as u32,
        bounds: union,
        group: 0..0,
    });
}

/// Gives every batch of `group` the paths of all of it.
fn close_group(group: &mut [PathBatch]) {
    let (Some(first), Some(last)) = (group.first(), group.last()) else {
        return;
    };
    let paths = first.paths.start..last.paths.end;
    for batch in group {
        batch.group = paths.clone();
    }
}

/// Writes every scene's instance data. Storage arrays share one staging
/// buffer; WebGL arrays start on both a texel boundary and a whole record,
/// so its shaders can index them absolutely through the instance texture.
fn upload(
    host: &mut impl FrameHost,
    state: &mut FrameState,
    scenes: &[PlannedScene],
    instances: &[PathInstance],
    sprites: &[PathSprite],
) -> Result<(Vec<SceneUpload>, PathUpload)> {
    const SCENE_ARRAYS: usize = 6;
    let mut arrays: Vec<&[u8]> = Vec::with_capacity(scenes.len() * SCENE_ARRAYS + 2);
    // SAFETY: the primitives and path records are `#[repr(C)]` plain data, as
    // upstream's `write_instance_binding` relies on too.
    unsafe {
        for planned in scenes {
            let scene = planned.scene;
            arrays.extend([
                bytes_of(&scene.quads),
                bytes_of(&scene.shadows),
                bytes_of(&scene.underlines),
                bytes_of(&scene.monochrome_sprites),
                bytes_of(&scene.subpixel_sprites),
                bytes_of(&scene.polychrome_sprites),
            ]);
        }
        arrays.extend([bytes_of(instances), bytes_of(sprites)]);
    }

    let alignment = host.instance_data_alignment();
    let texture_transport = matches!(host.target()?.instance_data, InstanceSource::Texture(_));
    const STRIDES: [usize; SCENE_ARRAYS + 2] = [
        size_of::<crate::Quad>(),
        size_of::<crate::Shadow>(),
        size_of::<crate::Underline>(),
        size_of::<crate::MonochromeSprite>(),
        size_of::<crate::SubpixelSprite>(),
        size_of::<crate::PolychromeSprite>(),
        size_of::<PathInstance>(),
        size_of::<PathSprite>(),
    ];
    let path_arrays = scenes.len() * SCENE_ARRAYS;
    let stride = |index: usize| match index.checked_sub(path_arrays) {
        Some(path_array) => STRIDES[SCENE_ARRAYS + path_array] as u64,
        None => STRIDES[index % SCENE_ARRAYS] as u64,
    };
    let offsets = &mut state.offsets;
    offsets.clear();
    let mut end = 0u64;
    for (index, data) in arrays.iter().enumerate() {
        let alignment = if texture_transport {
            common_multiple(alignment, stride(index))
        } else {
            alignment
        };
        let offset = end.next_multiple_of(alignment);
        offsets.push(offset);
        // An empty array takes no space: it gets no binding.
        if !data.is_empty() {
            end = offset + data.len() as u64;
        }
        if texture_transport {
            end = end.next_multiple_of(16);
        }
    }
    let end = end.next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
    if end > 0 {
        host.reserve_instance_data(end)?;
    }

    let target = host.target()?;
    if let InstanceSource::Storage(buffer) = target.instance_data
        && let Some(size) = wgpu::BufferSize::new(end)
    {
        let mut view = target
            .queue
            .write_buffer_with(buffer, 0, size)
            .context("instance upload rejected")?;
        for (&offset, data) in offsets.iter().zip(&arrays) {
            if !data.is_empty() {
                let offset = offset as usize;
                view.slice(offset..offset + data.len())
                    .copy_from_slice(data);
            }
        }
    }

    let mut writes =
        u64::from(matches!(target.instance_data, InstanceSource::Storage(_)) && end > 0);
    if let InstanceSource::Texture(_) = target.instance_data {
        for (&offset, data) in offsets.iter().zip(&arrays) {
            if !data.is_empty() {
                writes += host.write_instance_texture(offset, data) as u64;
            }
        }
    }

    let bytes = arrays.iter().map(|data| data.len() as u64).sum();
    state.instance_uploads = (bytes, writes);
    let (bind_groups, offsets) = (&state.bind_groups, &state.offsets);
    let layout = &target.bind_group_layouts.instances;
    let bind = |index: usize, label: &str| {
        let group = match target.instance_data {
            _ if arrays[index].is_empty() => None,
            InstanceSource::Storage(buffer) => Some(bind_groups.storage(
                target.device,
                layout,
                label,
                buffer,
                offsets[index],
                arrays[index].len() as u64,
            )),
            InstanceSource::Texture(view) => {
                bind_groups.instance_texture(target.device, layout, view)
            }
        };
        let first = if texture_transport {
            (offsets[index] / stride(index)) as u32
        } else {
            0
        };
        InstanceBinding { group, first }
    };
    let uploads = (0..scenes.len())
        .map(|scene| {
            let first = scene * SCENE_ARRAYS;
            SceneUpload {
                quads: bind(first, "quads_bind_group"),
                shadows: bind(first + 1, "shadows_bind_group"),
                underlines: bind(first + 2, "underlines_bind_group"),
                monochrome_sprites: bind(first + 3, "monochrome_sprites_bind_group"),
                subpixel_sprites: bind(first + 4, "subpixel_sprites_bind_group"),
                polychrome_sprites: bind(first + 5, "polychrome_sprites_bind_group"),
            }
        })
        .collect();
    let paths = scenes.len() * SCENE_ARRAYS;
    let paths = PathUpload {
        instances: bind(paths, "path_rasterization_bind_group"),
        sprites: bind(paths + 1, "path_sprites_bind_group"),
    };
    Ok((uploads, paths))
}

fn common_multiple(left: u64, right: u64) -> u64 {
    let (mut a, mut b) = (left, right);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    left / a * right
}

unsafe fn bytes_of<T>(instances: &[T]) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(
            instances.as_ptr() as *const u8,
            std::mem::size_of_val(instances),
        )
    }
}

fn record(
    target: &FrameTarget,
    state: &mut FrameState,
    frame_view: &wgpu::TextureView,
    clear: wgpu::Color,
    graph: &DrawGraph,
    paths: &PathUpload,
) -> wgpu::SubmissionIndex {
    let mut encoder = target
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("main_encoder"),
        });
    draw_scene(
        target,
        state,
        &mut encoder,
        &SceneDraw {
            scene: graph.scenes.len() - 1,
            paths,
            view: frame_view,
            clear: Some(clear),
            label: "main_pass",
            globals: target.globals_bind_group,
            path_targets: PathTargets {
                globals: target.path_globals_bind_group,
                intermediate: target.path_intermediate_view,
                msaa: target.path_msaa_view,
            },
            graph,
        },
    );
    target.queue.submit(std::iter::once(encoder.finish()))
}

/// A scene to draw, where, and with what.
pub(crate) struct SceneDraw<'a> {
    /// The index of the scene in the graph.
    pub(crate) scene: usize,
    pub(crate) paths: &'a PathUpload,
    pub(crate) view: &'a wgpu::TextureView,
    pub(crate) clear: Option<wgpu::Color>,
    pub(crate) label: &'a str,
    /// The globals the scene's primitives are drawn with.
    pub(crate) globals: &'a wgpu::BindGroup,
    pub(crate) path_targets: PathTargets<'a>,
    pub(crate) graph: &'a DrawGraph<'a>,
}

/// What a scene's paths are rasterized with: the globals and the
/// intermediate texture, both sized like the texture the scene is drawn into.
#[derive(Clone, Copy)]
pub(crate) struct PathTargets<'a> {
    pub(crate) globals: &'a wgpu::BindGroup,
    pub(crate) intermediate: Option<&'a wgpu::TextureView>,
    pub(crate) msaa: Option<&'a wgpu::TextureView>,
}

/// A batch to draw: indices into the [`DrawGraph`], so that the steps
/// outlive the frame's borrows and keep their allocation.
struct DrawStep {
    scene: usize,
    batch: PrimitiveBatch,
    clip: Option<usize>,
    /// The index of the batch in the frame's path batches.
    path: Option<usize>,
}

fn collect_steps(
    graph: &DrawGraph,
    index: usize,
    clips: &mut Vec<crate::platform::wgpu::fast::rounded_clip::Clip>,
    binding: Option<usize>,
    steps: &mut Vec<DrawStep>,
    cache: &mut crate::platform::wgpu::fast::rounded_clip::Cache,
    next_path: &mut usize,
) {
    let plan = &graph.scenes[index];
    let scene = plan.scene;
    let mut groups = plan.groups.iter();
    for batch in scene.batches() {
        if let PrimitiveBatch::PolychromeSprites {
            texture_id,
            ref range,
        } = batch
            && crate::platform::wgpu::fast::rounded_clip::group(scene, texture_id).is_some()
        {
            for (index, &content) in range.clone().zip(&mut groups) {
                clips.push(crate::platform::wgpu::fast::rounded_clip::Clip::new(
                    &scene.polychrome_sprites[index],
                    graph.scenes[content].scene,
                ));
                let child_binding = cache.sets.len();
                cache
                    .sets
                    .push([clips.len() as u32, cache.clips.len() as u32]);
                cache.clips.extend_from_slice(clips);
                collect_steps(
                    graph,
                    content,
                    clips,
                    Some(child_binding),
                    steps,
                    cache,
                    next_path,
                );
                clips.pop();
            }
            continue;
        }
        let path = matches!(&batch, PrimitiveBatch::Paths(range) if !range.is_empty())
            .then(|| std::mem::replace(next_path, *next_path + 1));
        steps.push(DrawStep {
            scene: index,
            batch,
            clip: binding,
            path,
        });
    }
}

/// Records the passes that draw `draw.scene` into `draw.view`.
pub(crate) fn draw_scene(
    target: &FrameTarget,
    state: &mut FrameState,
    encoder: &mut wgpu::CommandEncoder,
    draw: &SceneDraw,
) {
    let FrameState {
        bind_groups,
        paths,
        rounded_clips,
        steps,
        clip_stack,
        path_passes,
        ..
    } = state;
    let pipelines = target.pipelines;
    let texture_bind_group = |label: &str, view: &wgpu::TextureView, nearest: bool| {
        let sampler = if nearest {
            target.atlas_sampler_nearest
        } else {
            target.atlas_sampler
        };
        bind_groups.texture(
            target.device,
            &target.bind_group_layouts.texture,
            sampler,
            nearest,
            label,
            view,
        )
    };
    let intermediate = draw
        .path_targets
        .intermediate
        .map(|view| texture_bind_group("path_intermediate_texture_bind_group", view, false));

    steps.clear();
    rounded_clips.clips.clear();
    rounded_clips.sets.clear();
    collect_steps(
        draw.graph,
        draw.scene,
        clip_stack,
        None,
        steps,
        rounded_clips,
        &mut 0,
    );
    let clip_data = (!rounded_clips.sets.is_empty()).then(|| {
        rounded_clips.bind(
            target.device,
            target.queue,
            &target.bind_group_layouts.fast_rounded_clip.layout,
        )
    });
    let clip_binding = clip_data
        .as_ref()
        .map(|data| &data.0)
        .unwrap_or(&target.bind_group_layouts.fast_rounded_clip.unmasked);
    let clip_alignment = clip_data.as_ref().map_or(0, |data| data.1);
    let path_batches = draw.graph.path_batches;
    let mut group = steps
        .iter()
        .find_map(|step| path_batches.get(step.path?))
        .map(|batch| batch.group.clone());
    let mut rasterized = group.clone().is_some_and(|group| {
        rasterize_group(target, encoder, draw.path_targets, draw.paths, paths, group)
    });
    *path_passes = u64::from(rasterized);
    let mut pass = begin_main_pass(encoder, draw.view, draw.label, draw.clear);
    let mut bound = PassState::default();
    for step in steps.drain(..) {
        let upload = &draw.graph.uploads[step.scene];
        let clip_offset = step
            .clip
            .map_or(0, |index| (index as u32 + 1) * clip_alignment);
        let clip = (clip_binding, clip_offset);
        let nearest_image_sampling = polychrome_nearest_sampling(draw.graph.scenes, &step);
        let batch = step.batch;
        match batch {
            PrimitiveBatch::Quads(range) => draw_batch(
                &mut pass,
                &mut bound,
                clip,
                draw.globals,
                &pipelines.quads,
                &upload.quads,
                None,
                range,
            ),
            PrimitiveBatch::Shadows(range) => draw_batch(
                &mut pass,
                &mut bound,
                clip,
                draw.globals,
                &pipelines.shadows,
                &upload.shadows,
                None,
                range,
            ),
            PrimitiveBatch::Paths(range) => {
                if range.is_empty() {
                    continue;
                }
                let Some(batch) = step.path.and_then(|path| path_batches.get(path)) else {
                    continue;
                };
                if group.as_ref() != Some(&batch.group) {
                    drop(pass);
                    group = Some(batch.group.clone());
                    rasterized = rasterize_group(
                        target,
                        encoder,
                        draw.path_targets,
                        draw.paths,
                        paths,
                        batch.group.clone(),
                    );
                    *path_passes += u64::from(rasterized);
                    pass = begin_main_pass(encoder, draw.view, "main_pass_continued", None);
                    bound.forget();
                }
                if !rasterized || !has_triangles(paths, &batch.paths) {
                    continue;
                }
                let (Some(intermediate), Some(sprites)) =
                    (&intermediate, &draw.paths.sprites.group)
                else {
                    continue;
                };
                bound.set_pipeline(&mut pass, &pipelines.paths);
                bound.set_bind_group(&mut pass, 0, draw.globals);
                bound.set_bind_group(&mut pass, 1, sprites);
                bound.set_bind_group(&mut pass, 2, intermediate);
                bound.set_bind_group_dynamic(&mut pass, 3, clip_binding, clip_offset);
                pass.draw(
                    0..4,
                    (draw.paths.sprites.first + batch.sprites.start)
                        ..(draw.paths.sprites.first + batch.sprites.end),
                );
            }
            PrimitiveBatch::Underlines(range) => draw_batch(
                &mut pass,
                &mut bound,
                clip,
                draw.globals,
                &pipelines.underlines,
                &upload.underlines,
                None,
                range,
            ),
            PrimitiveBatch::MonochromeSprites { texture_id, range } => {
                let Some(texture) =
                    atlas_bind_group(target.atlas, &texture_bind_group, texture_id, false)
                else {
                    continue;
                };
                draw_batch(
                    &mut pass,
                    &mut bound,
                    clip,
                    draw.globals,
                    &pipelines.mono_sprites,
                    &upload.monochrome_sprites,
                    Some(&texture),
                    range,
                );
            }
            PrimitiveBatch::SubpixelSprites { texture_id, range } => {
                let Some(texture) =
                    atlas_bind_group(target.atlas, &texture_bind_group, texture_id, false)
                else {
                    continue;
                };
                draw_batch(
                    &mut pass,
                    &mut bound,
                    clip,
                    draw.globals,
                    pipelines
                        .subpixel_sprites
                        .as_ref()
                        .unwrap_or(&pipelines.mono_sprites),
                    &upload.subpixel_sprites,
                    Some(&texture),
                    range,
                );
            }
            PrimitiveBatch::PolychromeSprites { texture_id, range } => {
                let Some(texture) = atlas_bind_group(
                    target.atlas,
                    &texture_bind_group,
                    texture_id,
                    nearest_image_sampling,
                ) else {
                    continue;
                };
                draw_batch(
                    &mut pass,
                    &mut bound,
                    clip,
                    draw.globals,
                    &pipelines.poly_sprites,
                    &upload.polychrome_sprites,
                    Some(&texture),
                    range,
                );
            }
            // Surfaces are macOS-only for video playback and are not
            // implemented by the WGPU renderer.
            PrimitiveBatch::Surfaces(_surfaces) => {}
        }
    }
    drop(pass);
}

#[inline]
fn polychrome_nearest_sampling(scenes: &[PlannedScene], step: &DrawStep) -> bool {
    scenes[step.scene].nearest_image_sampling
}

/// The bind group of an atlas texture, or `None` once the atlas has released
/// it: the batch then belongs to a stale paint that will be replaced once its
/// view renders again, and is skipped, as upstream's `draw_sprites` does.
fn atlas_bind_group(
    atlas: &WgpuAtlas,
    texture_bind_group: &impl Fn(&str, &wgpu::TextureView, bool) -> wgpu::BindGroup,
    texture_id: AtlasTextureId,
    nearest: bool,
) -> Option<wgpu::BindGroup> {
    let texture_info = atlas.get_texture_info(texture_id)?;
    Some(texture_bind_group(
        "atlas_texture_bind_group",
        &texture_info.view,
        nearest,
    ))
}

/// Begins a pass that draws into `view`, cleared to `clear` if one is given.
fn begin_main_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &'a wgpu::TextureView,
    label: &str,
    clear: Option<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: match clear {
                    Some(color) => wgpu::LoadOp::Clear(color),
                    None => wgpu::LoadOp::Load,
                },
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        ..Default::default()
    })
}

#[allow(clippy::too_many_arguments)]
fn draw_batch(
    pass: &mut wgpu::RenderPass<'_>,
    state: &mut PassState,
    clip: (&wgpu::BindGroup, u32),
    globals: &wgpu::BindGroup,
    pipeline: &wgpu::RenderPipeline,
    instances: &InstanceBinding,
    texture: Option<&wgpu::BindGroup>,
    range: Range<usize>,
) {
    let (false, Some(group)) = (range.is_empty(), &instances.group) else {
        return;
    };
    state.set_pipeline(pass, pipeline);
    state.set_bind_group(pass, 0, globals);
    state.set_bind_group(pass, 1, group);
    if let Some(texture) = texture {
        state.set_bind_group(pass, 2, texture);
    }
    state.set_bind_group_dynamic(pass, 3, clip.0, clip.1);
    pass.draw(
        0..4,
        (instances.first + range.start as u32)..(instances.first + range.end as u32),
    );
}

/// What a path rasterization pass keeps of its target. Multisampled paths are
/// read only through their resolve, so storing the samples would write the
/// multisampled texture, several times the window's size, for nothing.
fn path_store_op(resolve_target: Option<&wgpu::TextureView>) -> wgpu::StoreOp {
    if resolve_target.is_some() {
        wgpu::StoreOp::Discard
    } else {
        wgpu::StoreOp::Store
    }
}

/// Whether any of the frame's `paths` has triangles.
fn has_triangles(geometry: &PathGeometry, paths: &Range<u32>) -> bool {
    geometry
        .ranges()
        .get(paths.start as usize..paths.end as usize)
        .is_some_and(|ranges| ranges.iter().any(|vertices| !vertices.is_empty()))
}

/// Rasterizes a group of the frame's paths into the cleared intermediate
/// texture, in a pass of its own, as upstream's `draw_paths_to_intermediate`
/// does for a batch: one draw a path, of its triangles in the path pool.
/// Returns false if there is nothing to rasterize or no intermediate texture
/// to rasterize into.
fn rasterize_group(
    target: &FrameTarget,
    encoder: &mut wgpu::CommandEncoder,
    targets: PathTargets,
    paths: &PathUpload,
    geometry: &PathGeometry,
    group: Range<u32>,
) -> bool {
    if !has_triangles(geometry, &group) {
        return false;
    }
    let (Some(path_intermediate_view), Some(pool), Some(instances)) = (
        targets.intermediate,
        geometry.bind_group(),
        &paths.instances.group,
    ) else {
        return false;
    };
    let (target_view, resolve_target) = match targets.msaa {
        Some(msaa_view) => (msaa_view, Some(path_intermediate_view)),
        None => (path_intermediate_view, None),
    };
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("path_rasterization_pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target_view,
            resolve_target,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: path_store_op(resolve_target),
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        ..Default::default()
    });
    pass.set_pipeline(&target.pipelines.path_rasterization);
    pass.set_bind_group(0, targets.globals, &[]);
    pass.set_bind_group(1, instances, &[]);
    pass.set_bind_group(2, pool, &[]);
    pass.set_bind_group(
        3,
        &target.bind_group_layouts.fast_rounded_clip.unmasked,
        &[0],
    );
    let ranges = &geometry.ranges()[group.start as usize..group.end as usize];
    for (path, vertices) in group.zip(ranges) {
        if !vertices.is_empty() {
            let instance = paths.instances.first + path;
            pass.draw(vertices.clone(), instance..instance + 1);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fast::rounded_clip::{ClipOperation, Shape, record};
    use crate::{Corners, Quad, Size, hsla, point};

    #[test]
    fn plan_scene_propagates_nearest_image_sampling_to_nested_rounded_clips() {
        let clip = |inset: f32, radius: f32| {
            let r = Size::new(ScaledPixels(radius), ScaledPixels(radius));
            Shape {
                bounds: Bounds::new(
                    point(ScaledPixels(inset), ScaledPixels(inset)),
                    Size::new(
                        ScaledPixels(80. - inset * 2.),
                        ScaledPixels(60. - inset * 2.),
                    ),
                ),
                radii: Corners {
                    top_left: r,
                    top_right: r,
                    bottom_right: r,
                    bottom_left: r,
                },
            }
        };
        let quad = Quad {
            bounds: Bounds::new(
                point(ScaledPixels(12.), ScaledPixels(12.)),
                Size::new(ScaledPixels(20.), ScaledPixels(20.)),
            ),
            content_mask: crate::scene::unbounded_scaled_content_mask(),
            local_content_mask: crate::scene::unbounded_scaled_content_mask(),
            background: hsla(0.5, 0.5, 0.5, 1.).into(),
            ..Default::default()
        };

        for nearest in [false, true] {
            let mut scene = Scene::default();
            record(&mut scene, ClipOperation::Begin(clip(0., 8.)));
            record(&mut scene, ClipOperation::Begin(clip(6., 4.)));
            scene.insert_primitive(quad.clone());
            record(&mut scene, ClipOperation::End);
            record(&mut scene, ClipOperation::End);
            scene.finish();
            scene.nearest_image_sampling = nearest;

            let mut scenes = Vec::new();
            let mut paths = Vec::new();
            let mut sprites = Vec::new();
            let mut path_batches = Vec::new();
            let mut group_start = 0;
            plan_scene(
                &scene,
                false,
                &mut scenes,
                &mut paths,
                &mut sprites,
                &mut path_batches,
                &mut group_start,
            );

            assert_eq!(scenes.len(), 3, "expected inner, outer, and root scenes");
            for (idx, planned) in scenes.iter().enumerate() {
                assert_eq!(
                    planned.nearest_image_sampling, nearest,
                    "scene[{idx}] must inherit root nearest_image_sampling={nearest}"
                );
            }
        }

        // Sibling isolation: enabling nearest sampling on one clip branch propagates
        // into its nested child without leaking into a sibling clip or the root.
        let mut scene = Scene::default();
        record(&mut scene, ClipOperation::Begin(clip(0., 8.)));
        record(&mut scene, ClipOperation::Begin(clip(6., 4.)));
        scene.insert_primitive(quad.clone());
        record(&mut scene, ClipOperation::End);
        record(&mut scene, ClipOperation::End);
        record(&mut scene, ClipOperation::Begin(clip(10., 6.)));
        scene.insert_primitive(quad);
        record(&mut scene, ClipOperation::End);
        scene.finish();
        scene.nearest_image_sampling = false;
        let first_child = scene
            .layers
            .frames
            .iter_mut()
            .find_map(|frame| match &mut frame.content {
                crate::LayerContent::Scene(child) => Some(child),
                crate::LayerContent::Empty => None,
            })
            .expect("first sibling clip scene");
        first_child.nearest_image_sampling = true;

        let mut scenes = Vec::new();
        let mut paths = Vec::new();
        let mut sprites = Vec::new();
        let mut path_batches = Vec::new();
        let mut group_start = 0;
        plan_scene(
            &scene,
            false,
            &mut scenes,
            &mut paths,
            &mut sprites,
            &mut path_batches,
            &mut group_start,
        );
        let flags: Vec<bool> = scenes.iter().map(|s| s.nearest_image_sampling).collect();
        assert_eq!(flags, vec![true, true, false, false]);
    }

    #[test]
    fn polychrome_batch_uses_step_scene_nearest_image_sampling() {
        let clip = Shape {
            bounds: Bounds::new(
                point(ScaledPixels(0.), ScaledPixels(0.)),
                Size::new(ScaledPixels(80.), ScaledPixels(60.)),
            ),
            radii: Corners {
                top_left: Size::new(ScaledPixels(6.), ScaledPixels(6.)),
                top_right: Size::new(ScaledPixels(6.), ScaledPixels(6.)),
                bottom_right: Size::new(ScaledPixels(6.), ScaledPixels(6.)),
                bottom_left: Size::new(ScaledPixels(6.), ScaledPixels(6.)),
            },
        };
        let sprite = crate::PolychromeSprite {
            order: 0,
            pad: 0,
            tile: crate::AtlasTile {
                texture_id: AtlasTextureId {
                    index: 1,
                    kind: crate::AtlasTextureKind::Polychrome,
                },
                tile_id: crate::TileId(1),
                padding: 0,
                bounds: Bounds::default(),
            },
            grayscale: false.into(),
            opacity: 1.0,
            bounds: Bounds::new(
                point(ScaledPixels(10.), ScaledPixels(10.)),
                Size::new(ScaledPixels(20.), ScaledPixels(20.)),
            ),
            content_mask: crate::scene::unbounded_scaled_content_mask(),
            corner_radii: Corners::default(),
            transformation: crate::TransformationMatrix::unit(),
            local_content_mask: crate::scene::unbounded_scaled_content_mask(),
            pad2: [0; 2],
        };

        let mut scene = Scene::default();
        record(&mut scene, ClipOperation::Begin(clip));
        scene.insert_primitive(sprite);
        record(&mut scene, ClipOperation::End);
        scene.finish();
        scene.nearest_image_sampling = false;
        let child = scene
            .layers
            .frames
            .iter_mut()
            .find_map(|frame| match &mut frame.content {
                crate::LayerContent::Scene(child) => Some(child),
                crate::LayerContent::Empty => None,
            })
            .expect("child clip scene");
        child.nearest_image_sampling = true;

        let mut scenes = Vec::new();
        let mut paths = Vec::new();
        let mut sprites = Vec::new();
        let mut path_batches = Vec::new();
        let mut group_start = 0;
        let root_scene = plan_scene(
            &scene,
            false,
            &mut scenes,
            &mut paths,
            &mut sprites,
            &mut path_batches,
            &mut group_start,
        );
        let graph = DrawGraph {
            scenes: &scenes,
            uploads: &[],
            path_batches: &path_batches,
        };
        let mut clip_stack = Vec::new();
        let mut steps = Vec::new();
        let mut rounded_clips = crate::platform::wgpu::fast::rounded_clip::Cache::default();
        collect_steps(
            &graph,
            root_scene,
            &mut clip_stack,
            None,
            &mut steps,
            &mut rounded_clips,
            &mut 0,
        );
        let poly_step = steps
            .iter()
            .find(|step| matches!(step.batch, PrimitiveBatch::PolychromeSprites { .. }))
            .expect("polychrome sprite step from child clip scene");
        assert_ne!(poly_step.scene, root_scene);
        assert!(!scenes[root_scene].nearest_image_sampling);
        assert!(
            polychrome_nearest_sampling(&scenes, poly_step),
            "polychrome batch must read nearest_image_sampling from step.scene, not draw.scene"
        );
    }
}
