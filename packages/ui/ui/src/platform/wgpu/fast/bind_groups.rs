//! Bind groups kept from frame to frame instead of created for every batch.
//!
//! Upstream creates a texture bind group for every sprite batch and an
//! instance bind group for every primitive kind, every frame. Creating a bind
//! group goes through wgpu-core's validation and the driver's descriptor
//! allocator, and a frame of text-heavy UI has one sprite batch per run of
//! glyphs between two quads. The same atlas texture is bound again and again,
//! and the instance ranges repeat whenever a frame's primitive counts do.

use std::cell::{Cell, RefCell};
use std::num::NonZeroU64;

use crate::collections::HashMap;

/// Frames an unused bind group is kept for before it is dropped. A bind group
/// keeps its texture view or buffer alive, so entries must not linger.
const KEEP_FRAMES: u64 = 2;

#[cfg(all(test, target_os = "linux"))]
#[path = "../../../../tests/wgpu_frame_scratch_cache/mod.rs"]
mod frame_scratch_tests;

#[derive(Default)]
pub(crate) struct BindGroupCache {
    frame: Cell<u64>,
    textures: RefCell<HashMap<wgpu::TextureView, [Option<(wgpu::BindGroup, u64)>; 2]>>,
    /// Keyed by buffer, then by range, so that a hit clones no buffer.
    instances: RefCell<HashMap<wgpu::Buffer, HashMap<(u64, u64), (wgpu::BindGroup, u64)>>>,
    /// The renderer has one instance texture at a time, bound without a
    /// sampler, so its bind group has a slot of its own.
    instance_texture: RefCell<Option<(wgpu::TextureView, (wgpu::BindGroup, u64))>>,
}

impl BindGroupCache {
    /// Starts a frame: drops the bind groups no frame has used lately.
    pub(crate) fn begin_frame(&mut self) {
        let frame = self.frame.get() + 1;
        self.frame.set(frame);
        let keep = |(_, used): &mut (wgpu::BindGroup, u64)| *used + KEEP_FRAMES >= frame;
        self.textures.get_mut().retain(|_, slots| {
            for slot in slots.iter_mut() {
                if slot.as_mut().is_some_and(|entry| !keep(entry)) {
                    *slot = None;
                }
            }
            slots.iter().any(Option::is_some)
        });
        // A buffer that grew gives way to a new one: drop its emptied map too.
        self.instances.get_mut().retain(|_, ranges| {
            ranges.retain(|_, entry| keep(entry));
            !ranges.is_empty()
        });
        self.instance_texture
            .get_mut()
            .take_if(|(_, entry)| !keep(entry));
    }

    /// The bind group of `view` with `sampler`, in the `layout` that every
    /// texture bind group of the renderer shares.
    pub(crate) fn texture(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        nearest: bool,
        label: &str,
        view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let frame = self.frame.get();
        let slot_index = usize::from(nearest);
        let mut textures = self.textures.borrow_mut();
        if let Some(slots) = textures.get_mut(view) {
            if let Some((bind_group, used)) = &mut slots[slot_index] {
                *used = frame;
                return bind_group.clone();
            }
            let bind_group = Self::create_texture_bind_group(device, layout, sampler, label, view);
            slots[slot_index] = Some((bind_group.clone(), frame));
            return bind_group;
        }
        let bind_group = Self::create_texture_bind_group(device, layout, sampler, label, view);
        let mut slots = [None, None];
        slots[slot_index] = Some((bind_group.clone(), frame));
        textures.insert(view.clone(), slots);
        bind_group
    }

    fn create_texture_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        label: &str,
        view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// The bind group of the instance texture `view`, in the `layout` of
    /// instance bind groups.
    pub(crate) fn instance_texture(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        view: &wgpu::TextureView,
    ) -> Option<wgpu::BindGroup> {
        let frame = self.frame.get();
        let mut slot = self.instance_texture.borrow_mut();
        if slot.as_ref().is_none_or(|(cached, _)| cached != view) {
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frame_instance_texture"),
                layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                }],
            });
            *slot = Some((view.clone(), (bind_group, frame)));
        }
        slot.as_mut().map(|(_, (bind_group, used))| {
            *used = frame;
            bind_group.clone()
        })
    }

    /// The bind group of `size` bytes of the storage `buffer` at `offset`.
    pub(crate) fn storage(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        label: &str,
        buffer: &wgpu::Buffer,
        offset: u64,
        size: u64,
    ) -> wgpu::BindGroup {
        let frame = self.frame.get();
        let mut instances = self.instances.borrow_mut();
        if let Some((bind_group, used)) = instances
            .get_mut(buffer)
            .and_then(|ranges| ranges.get_mut(&(offset, size)))
        {
            *used = frame;
            return bind_group.clone();
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset,
                    size: NonZeroU64::new(size),
                }),
            }],
        });
        instances
            .entry(buffer.clone())
            .or_default()
            .insert((offset, size), (bind_group.clone(), frame));
        bind_group
    }
}
