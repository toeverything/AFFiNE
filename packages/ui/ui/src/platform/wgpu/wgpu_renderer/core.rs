use super::{pipelines::*, *};

/// GPU resources that must be dropped together during device recovery.
pub(crate) struct WgpuResources {
    pub(crate) device: Arc<wgpu::Device>,
    pub(crate) queue: Arc<wgpu::Queue>,
    pub(crate) pipelines: WgpuPipelines,
    pub(crate) bind_group_layouts: WgpuBindGroupLayouts,
    pub(crate) atlas_sampler: wgpu::Sampler,
    pub(crate) atlas_sampler_nearest: wgpu::Sampler,
    pub(crate) globals_buffer: wgpu::Buffer,
    pub(crate) globals_bind_group: wgpu::BindGroup,
    pub(crate) path_globals_bind_group: wgpu::BindGroup,
    pub(crate) instance_data: InstanceData,
    pub(super) path_intermediate_texture: Option<wgpu::Texture>,
    pub(crate) path_intermediate_view: Option<wgpu::TextureView>,
    pub(super) path_msaa_texture: Option<wgpu::Texture>,
    pub(crate) path_msaa_view: Option<wgpu::TextureView>,
}

impl WgpuResources {
    pub(super) fn invalidate_intermediate_textures(&mut self) {
        self.path_intermediate_texture = None;
        self.path_intermediate_view = None;
        self.path_msaa_texture = None;
        self.path_msaa_view = None;
    }
}

pub(crate) struct WgpuRendererCore {
    pub(crate) resources: WgpuResources,
    pub(crate) atlas: Arc<WgpuAtlas>,
    pub(crate) path_globals_offset: u64,
    pub(crate) gamma_offset: u64,
    pub(crate) instance_data_capacity: u64,
    max_instance_data_size: u64,
    pub(crate) instance_data_alignment: u64,
    pub(crate) uses_webgl_instance_data: bool,
    pub(crate) rendering_params: RenderingParameters,
    pub(super) is_bgr: bool,
    pub(super) dual_source_blending: bool,
    pub(super) adapter_info: wgpu::AdapterInfo,
    pub(crate) target_format: wgpu::TextureFormat,
    pub(super) max_texture_size: u32,
    pub(crate) fast_frame: crate::platform::wgpu::fast::frame::FrameState,
}

impl WgpuRendererCore {
    fn create_path_texture(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        sample_count: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let (label, extra_usage) = if sample_count == 1 {
            ("path_intermediate", wgpu::TextureUsages::TEXTURE_BINDING)
        } else {
            ("path_msaa", wgpu::TextureUsages::empty())
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | extra_usage,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    /// With `uses_webgl_instance_data`, instance data and path triangles go
    /// through `Rgba32Uint` textures, as WebGL2 needs.
    pub(super) fn new(
        context: &WgpuContext,
        atlas: Arc<WgpuAtlas>,
        target_format: wgpu::TextureFormat,
        alpha_mode: wgpu::CompositeAlphaMode,
        uses_webgl_instance_data: bool,
        cache: Option<&PipelineCache>,
    ) -> Self {
        let device = Arc::clone(&context.device);
        let rendering_params = RenderingParameters::new(&context.adapter, target_format);
        let dual_source_blending =
            context.supports_dual_source_blending() && !uses_webgl_instance_data;
        let key = PipelineCacheKey {
            surface_format: target_format,
            alpha_mode,
            path_sample_count: rendering_params.path_sample_count,
            dual_source_blending,
            uses_webgl_instance_data,
        };
        // wgpu pools this layout on the device. Each window owns its clip bindings.
        let fast_rounded_clip = super::super::fast::rounded_clip::Bindings::new(&device);
        let build = || {
            let layouts = Self::create_bind_group_layouts(&device, key.uses_webgl_instance_data);
            let pipelines =
                Self::create_pipelines(&device, &layouts, &fast_rounded_clip.layout, key);
            (layouts, pipelines)
        };
        let (layouts, pipelines) = match cache {
            Some(cache) => cache.lock().entry(key).or_insert_with(build).clone(),
            None => build(),
        };
        let bind_group_layouts = WgpuBindGroupLayouts {
            fast_rounded_clip,
            layouts,
        };
        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let atlas_sampler_nearest = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas_sampler_nearest"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let uniform_alignment = device.limits().min_uniform_buffer_offset_alignment as u64;
        let globals_size = std::mem::size_of::<GlobalParams>() as u64;
        let gamma_size = std::mem::size_of::<GammaParams>() as u64;
        let path_globals_offset = globals_size.next_multiple_of(uniform_alignment);
        let gamma_offset = (path_globals_offset + globals_size).next_multiple_of(uniform_alignment);
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals_buffer"),
            size: gamma_offset + gamma_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (
            instance_data,
            instance_data_capacity,
            max_instance_data_size,
            instance_data_alignment,
        ) = if uses_webgl_instance_data {
            let max_texture_dimension = device.limits().max_texture_dimension_2d;
            let max_instance_data_size = (u64::from(max_texture_dimension).pow(2)
                * INSTANCE_TEXTURE_TEXEL_SIZE)
                .min(MAX_INSTANCE_BUFFER_SIZE);
            let initial_capacity = (2 * 1024 * 1024).min(max_instance_data_size);
            let (instance_data, capacity) =
                Self::create_instance_texture(&device, initial_capacity, max_texture_dimension);
            (
                instance_data,
                capacity,
                max_instance_data_size,
                INSTANCE_TEXTURE_TEXEL_SIZE,
            )
        } else {
            let max_buffer_size = device
                .limits()
                .max_buffer_size
                .min(device.limits().max_storage_buffer_binding_size)
                .min(MAX_INSTANCE_BUFFER_SIZE);
            let initial_capacity = (2 * 1024 * 1024).min(max_buffer_size);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instance_buffer"),
                size: initial_capacity,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (
                InstanceData::Storage(buffer),
                initial_capacity,
                max_buffer_size,
                device.limits().min_storage_buffer_offset_alignment as u64,
            )
        };
        let bind_globals = |label, offset| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &bind_group_layouts.globals,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &globals_buffer,
                            offset,
                            size: NonZeroU64::new(globals_size),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &globals_buffer,
                            offset: gamma_offset,
                            size: NonZeroU64::new(gamma_size),
                        }),
                    },
                ],
            })
        };
        let globals_bind_group = bind_globals("globals_bind_group", 0);
        let path_globals_bind_group = bind_globals("path_globals_bind_group", path_globals_offset);

        Self {
            resources: WgpuResources {
                device,
                queue: Arc::clone(&context.queue),
                pipelines,
                bind_group_layouts,
                atlas_sampler,
                atlas_sampler_nearest,
                globals_buffer,
                globals_bind_group,
                path_globals_bind_group,
                instance_data,
                path_intermediate_texture: None,
                path_intermediate_view: None,
                path_msaa_texture: None,
                path_msaa_view: None,
            },
            atlas,
            path_globals_offset,
            gamma_offset,
            instance_data_capacity,
            max_instance_data_size,
            instance_data_alignment,
            uses_webgl_instance_data,
            rendering_params,
            is_bgr: false,
            dual_source_blending,
            adapter_info: context.adapter.get_info(),
            target_format,
            max_texture_size: context.device.limits().max_texture_dimension_2d,
            fast_frame: crate::platform::wgpu::fast::frame::FrameState::default(),
        }
    }

    pub(crate) fn resources(&self) -> &WgpuResources {
        &self.resources
    }

    /// Path rendering goes through an intermediate texture that must match the frame
    /// target's dimensions, so the textures are keyed by size and rebuilt on mismatch.
    fn ensure_intermediate_textures(&mut self, size: Size<DevicePixels>) {
        let width = size.width.0 as u32;
        let height = size.height.0 as u32;
        if self
            .resources
            .path_intermediate_texture
            .as_ref()
            .is_some_and(|texture| texture.width() == width && texture.height() == height)
        {
            return;
        }

        let path_sample_count = self.rendering_params.path_sample_count;
        let resources = &mut self.resources;

        let (texture, view) =
            Self::create_path_texture(&resources.device, self.target_format, width, height, 1);
        resources.path_intermediate_texture = Some(texture);
        resources.path_intermediate_view = Some(view);

        if path_sample_count > 1 {
            let (texture, view) = Self::create_path_texture(
                &resources.device,
                self.target_format,
                width,
                height,
                path_sample_count,
            );
            resources.path_msaa_texture = Some(texture);
            resources.path_msaa_view = Some(view);
        }
    }

    pub(crate) fn render_frame(
        &mut self,
        scene: &Scene,
        target_view: &wgpu::TextureView,
        size: Size<DevicePixels>,
        premultiplied_alpha: bool,
        clear_color: wgpu::Color,
    ) -> Result<wgpu::SubmissionIndex> {
        anyhow::ensure!(
            size.width.0 > 0 && size.height.0 > 0,
            "invalid render target size: {size:?}"
        );
        anyhow::ensure!(
            size.width.0 as u32 <= self.max_texture_size
                && size.height.0 as u32 <= self.max_texture_size,
            "render target size {size:?} exceeds maximum texture dimension {}",
            self.max_texture_size
        );

        self.atlas.before_frame();
        self.ensure_intermediate_textures(size);

        let gamma_params = GammaParams {
            gamma_ratios: self.rendering_params.gamma_ratios,
            grayscale_enhanced_contrast: self.rendering_params.grayscale_enhanced_contrast,
            subpixel_enhanced_contrast: self.rendering_params.subpixel_enhanced_contrast,
            is_bgr: self.is_bgr as u32,
            _pad: 0,
        };
        let globals = GlobalParams {
            viewport_size: [size.width.0 as f32, size.height.0 as f32],
            premultiplied_alpha: premultiplied_alpha as u32,
            pad: 0,
        };
        let path_globals = GlobalParams {
            premultiplied_alpha: 0,
            ..globals
        };
        crate::platform::wgpu::fast::globals::write_globals(
            self,
            &globals,
            &path_globals,
            &gamma_params,
        );

        self.record_frame(scene, target_view, clear_color)
            .inspect_err(|_| {
                // Queue writes are staged before encoding; flush them even if the frame fails.
                self.resources.queue.submit(std::iter::empty());
            })
    }

    fn record_frame(
        &mut self,
        scene: &Scene,
        frame_view: &wgpu::TextureView,
        clear_color: wgpu::Color,
    ) -> Result<wgpu::SubmissionIndex> {
        crate::platform::wgpu::fast::frame::record_into(self, scene, frame_view, clear_color)
    }

    /// Writes `data` at byte `offset` of the WebGL instance texture, and
    /// returns the `write_texture` calls: none on the storage-buffer path.
    pub(crate) fn write_instance_texture(
        resources: &WgpuResources,
        offset: u64,
        data: &[u8],
    ) -> usize {
        let InstanceData::Texture {
            texture,
            width,
            height,
            ..
        } = &resources.instance_data
        else {
            return 0;
        };
        crate::platform::wgpu::fast::texels::write(
            &resources.queue,
            texture,
            (*width, *height),
            offset,
            data,
        )
    }

    pub(crate) fn grow_instance_data(&mut self, required: u64) -> Result<()> {
        let capacity = (self.instance_data_capacity * 2)
            .max(required.next_power_of_two())
            .min(self.max_instance_data_size);
        anyhow::ensure!(
            capacity >= required,
            "instance data needs {required} bytes, above the maximum of {}",
            self.max_instance_data_size
        );
        anyhow::ensure!(
            capacity > self.instance_data_capacity,
            "frame instance data exceeds the {}-byte maximum",
            self.max_instance_data_size
        );
        log::debug!(
            "instance data grown from {} to {capacity}",
            self.instance_data_capacity
        );
        // Bind groups created earlier in the frame keep the previous buffer or
        // texture alive, so allocations written before the grow remain valid;
        // only subsequent writes land in the new allocation.
        let uses_webgl_instance_data = self.uses_webgl_instance_data;
        let resources = &mut self.resources;
        if uses_webgl_instance_data {
            let max_texture_dimension = resources.device.limits().max_texture_dimension_2d;
            let (instance_data, actual_capacity) =
                Self::create_instance_texture(&resources.device, capacity, max_texture_dimension);
            resources.instance_data = instance_data;
            self.instance_data_capacity = actual_capacity;
        } else {
            resources.instance_data =
                InstanceData::Storage(resources.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("instance_buffer"),
                    size: capacity,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            self.instance_data_capacity = capacity;
        }
        Ok(())
    }
}

pub(crate) struct RenderingParameters {
    pub(crate) path_sample_count: u32,
    pub(crate) gamma_ratios: [f32; 4],
    pub(crate) grayscale_enhanced_contrast: f32,
    pub(crate) subpixel_enhanced_contrast: f32,
}

impl RenderingParameters {
    pub(crate) fn new(adapter: &wgpu::Adapter, surface_format: wgpu::TextureFormat) -> Self {
        use std::env;

        let format_features = adapter.get_texture_format_features(surface_format);
        let path_sample_count = [4, 2, 1]
            .into_iter()
            .find(|&n| format_features.flags.sample_count_supported(n))
            .unwrap_or(1);

        let gamma = env::var("ZED_FONTS_GAMMA")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.8_f32)
            .clamp(1.0, 2.2);
        let gamma_ratios = get_gamma_correction_ratios(gamma);

        let grayscale_enhanced_contrast = env::var("ZED_FONTS_GRAYSCALE_ENHANCED_CONTRAST")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.0_f32)
            .max(0.0);

        let subpixel_enhanced_contrast = env::var("ZED_FONTS_SUBPIXEL_ENHANCED_CONTRAST")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.5_f32)
            .max(0.0);

        Self {
            path_sample_count,
            gamma_ratios,
            grayscale_enhanced_contrast,
            subpixel_enhanced_contrast,
        }
    }
}
