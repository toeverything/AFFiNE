//! The pool that keeps path triangles on the GPU from one frame to the next
//! (see `crate::fast::resident_paths`): a storage buffer, or on WebGL2 an
//! `Rgba32Uint` texture of one texel a vertex. Shaders read it at
//! `@group(2) @binding(0)` of the path rasterization pipeline, which has the
//! layout of the instance data.

use std::ops::Range;

use anyhow::{Context as _, Result};

use crate::fast::resident_paths::ResidentPaths;
use crate::path::PathInstance;
use crate::platform::wgpu::fast::frame::{FrameTarget, InstanceSource};
use crate::platform::wgpu::fast::texels;
use crate::{PathVertex, Pixels, ScenePath};

/// The path triangles a renderer keeps, and what frames uploaded.
#[derive(Default)]
pub(crate) struct PathGeometry {
    resident: ResidentPaths,
    pool: Option<Pool>,
    ranges: Vec<Range<u32>>,
    /// What the last frame uploaded.
    pub(crate) uploaded: Uploaded,
}

/// What a frame uploaded to its path pool.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Uploaded {
    pub(crate) bytes: u64,
    /// The `write_buffer` or `write_texture` calls.
    pub(crate) writes: u64,
    /// Whether a new pool took the place of the old one.
    pub(crate) new_pool: bool,
}

struct Pool {
    data: PoolData,
    bind_group: wgpu::BindGroup,
}

enum PoolData {
    Buffer(wgpu::Buffer),
    Texture {
        texture: wgpu::Texture,
        size: (u32, u32),
    },
}

impl PathGeometry {
    /// The vertices of each path the frame placed, in order.
    pub(crate) fn ranges(&self) -> &[Range<u32>] {
        &self.ranges
    }

    /// The bind group of the pool.
    pub(crate) fn bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.pool.as_ref().map(|pool| &pool.bind_group)
    }

    /// What the GPU draws `path` with, which the frame placed.
    pub(crate) fn instance(&self, path: &ScenePath) -> PathInstance {
        self.resident.instance(path)
    }

    /// Starts a frame and uploads the triangles of `paths` the pool lacks.
    /// After an error the pool starts over: the next frame uploads all it
    /// draws.
    pub(crate) fn place(&mut self, target: &FrameTarget, paths: &[&ScenePath]) -> Result<()> {
        let placed = self.upload(target, paths);
        if placed.is_err() {
            self.resident.reset();
            self.pool = None;
        }
        self.ranges.clear();
        let resident = &self.resident;
        self.ranges
            .extend(paths.iter().map(|path| resident.range(&path.vertices)));
        placed
    }

    fn upload(&mut self, target: &FrameTarget, paths: &[&ScenePath]) -> Result<()> {
        let texture = matches!(target.instance_data, InstanceSource::Texture(_));
        let limits = target.device.limits();
        let max = if texture {
            u64::from(limits.max_texture_dimension_2d).pow(2)
        } else {
            limits
                .max_storage_buffer_binding_size
                .min(limits.max_buffer_size)
                / TEXEL
        };
        let upload = self
            .resident
            .place_paths(paths, max.min(u64::from(u32::MAX)) as u32)?;
        if let Some(vertices) = upload.new_pool {
            self.pool = Some(Pool::new(target, texture, vertices));
        }
        self.uploaded = Uploaded {
            new_pool: upload.new_pool.is_some(),
            ..Uploaded::default()
        };
        if !upload.vertices.is_empty() {
            let pool = self.pool.as_ref().context("no path pool to upload to")?;
            self.uploaded.bytes = std::mem::size_of_val(upload.vertices) as u64;
            self.uploaded.writes = pool.write(target, upload.first, upload.vertices);
        }
        Ok(())
    }
}

/// The bytes of a vertex, which a texel holds.
const TEXEL: u64 = texels::TEXEL_SIZE;

impl Pool {
    /// Writes `vertices` from vertex `first` of the pool, and returns the
    /// write calls.
    fn write(&self, target: &FrameTarget, first: u32, vertices: &[PathVertex<Pixels>]) -> u64 {
        // SAFETY: `PathVertex<Pixels>` is `#[repr(C)]` plain `f32` data
        // without padding.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                vertices.as_ptr().cast::<u8>(),
                std::mem::size_of_val::<[PathVertex<Pixels>]>(vertices),
            )
        };
        let offset = u64::from(first) * TEXEL;
        match &self.data {
            PoolData::Buffer(buffer) => {
                target.queue.write_buffer(buffer, offset, bytes);
                1
            }
            PoolData::Texture { texture, size } => {
                texels::write(target.queue, texture, *size, offset, bytes) as u64
            }
        }
    }

    fn new(target: &FrameTarget, texture: bool, vertices: u32) -> Self {
        let data = if texture {
            let max = target.device.limits().max_texture_dimension_2d;
            let width = vertices.clamp(1, max);
            let height = vertices.div_ceil(width).clamp(1, max);
            PoolData::Texture {
                texture: target.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("path_pool"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba32Uint,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                }),
                size: (width, height),
            }
        } else {
            PoolData::Buffer(target.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("path_pool"),
                size: u64::from(vertices) * TEXEL,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }))
        };
        let view;
        let resource = match &data {
            PoolData::Buffer(buffer) => buffer.as_entire_binding(),
            PoolData::Texture { texture, .. } => {
                view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                wgpu::BindingResource::TextureView(&view)
            }
        };
        let bind_group = target.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("path_pool_bind_group"),
            layout: &target.bind_group_layouts.instances,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource,
            }],
        });
        Self { data, bind_group }
    }
}
