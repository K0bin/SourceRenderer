use std::ffi::{c_void, CString};
use std::hash::Hash;
use std::sync::Arc;

use ash::vk;
use ash::vk::{CopyBufferInfo2, CopyBufferToImageInfo2, Handle};
use crossbeam_utils::atomic::AtomicCell;
use smallvec::SmallVec;
use sourcerenderer_core::gpu::{self, Barrier, BarrierSync, BindingFrequency, Buffer as _, BufferArrayEntry, QueueOwnershipTransfer, SplitBarrierWait, TextureLayout, TexturePlane, TextureSubresource};
use sourcerenderer_core::Vec3UI;
use super::*;

#[allow(clippy::vec_box)]
pub struct VkCommandPool {
    raw: Arc<RawVkCommandPool>,
    shared: Arc<VkShared>,
    _flags: gpu::CommandPoolFlags,
    queue_family_index: u32,
    caches: DescriptorCaches,
}

impl VkCommandPool {
    pub(crate) fn new(
        device: &Arc<RawVkDevice>,
        queue_family_index: u32,
        flags: gpu::CommandPoolFlags,
        shared: &Arc<VkShared>,
        name: Option<&str>,
    ) -> Self {
        let mut vk_flags = vk::CommandPoolCreateFlags::empty();
        if flags.contains(gpu::CommandPoolFlags::TRANSIENT) {
            vk_flags |= vk::CommandPoolCreateFlags::TRANSIENT;
        }

        let create_info = vk::CommandPoolCreateInfo {
            queue_family_index,
            flags: vk_flags,
            ..Default::default()
        };

        Self {
            raw: Arc::new(RawVkCommandPool::new(device, &create_info, name).unwrap()),
            shared: shared.clone(),
            _flags: flags,
            queue_family_index,
            caches: DescriptorCaches::new(device),
        }
    }
}

impl gpu::CommandPool<VkBackend> for VkCommandPool {
    unsafe fn create_command_buffer(&mut self, name: Option<&str>) -> VkCommandBuffer {
        let buffer = VkCommandBuffer::new(
            &self.raw.device,
            &self.raw,
            self.queue_family_index,
            &self.shared,
            name,
        );
        buffer
    }

    unsafe fn reset(&mut self) {
        self.caches.reset();
        unsafe {
            self.raw
                .device
                .reset_command_pool(**self.raw, vk::CommandPoolResetFlags::empty())
                .unwrap();
        }
    }
}

#[derive(PartialEq, Eq, Hash, Clone, Copy, Debug)]
#[repr(u32)]
pub(crate) enum VkCommandBufferState {
    Ready,
    Recording,
    Finished,
    Submitted,
}

#[derive(Clone)]
struct VkRayTracingBufferRegions {
    raygen_sbt_region: vk::StridedDeviceAddressRegionKHR,
    closest_hit_sbt_region: vk::StridedDeviceAddressRegionKHR,
    miss_sbt_region: vk::StridedDeviceAddressRegionKHR,
}

pub struct VkCommandBuffer {
    cmd_buffer: vk::CommandBuffer,
    _pool: Arc<RawVkCommandPool>,
    device: Arc<RawVkDevice>,
    state: AtomicCell<VkCommandBufferState>,
    shared: Arc<VkShared>,
    bound_pipeline_layout: Option<Arc<VkPipelineLayout>>,
    bound_pipeline_shader_stages: vk::ShaderStageFlags,
    bound_pipeline_uses_bindless: bool,
    rt_regions: Option<VkRayTracingBufferRegions>,
    descriptor_manager: VkBindingManager,
    is_in_render_pass: bool,
    query_pool: Option<vk::QueryPool>,
}

impl VkCommandBuffer {
    pub(crate) fn new(
        device: &Arc<RawVkDevice>,
        pool: &Arc<RawVkCommandPool>,
        _queue_family_index: u32,
        shared: &Arc<VkShared>,
        name: Option<&str>,
    ) -> Self {
        let buffers_create_info = vk::CommandBufferAllocateInfo {
            command_pool: ***pool,
            level: vk::CommandBufferLevel::PRIMARY,
            command_buffer_count: 1, // TODO: figure out how many buffers per pool (maybe create a new pool once we've run out?)
            ..Default::default()
        };
        let mut buffers = unsafe { device.allocate_command_buffers(&buffers_create_info) }.unwrap();

        if let Some(name) = name {
            if let Some(debug_utils) = device.debug_utils.as_ref() {
                let name_cstring = CString::new(name).unwrap();
                unsafe {
                    debug_utils
                        .set_debug_utils_object_name(&vk::DebugUtilsObjectNameInfoEXT {
                            object_type: vk::ObjectType::COMMAND_BUFFER,
                            object_handle: buffers[0].as_raw(),
                            p_object_name: name_cstring.as_ptr(),
                            ..Default::default()
                        })
                        .unwrap();
                }
            }
        }

        VkCommandBuffer {
            cmd_buffer: buffers.pop().unwrap(),
            _pool: pool.clone(),
            device: device.clone(),
            shared: shared.clone(),
            bound_pipeline_layout: None,
            bound_pipeline_shader_stages: vk::ShaderStageFlags::empty(),
            bound_pipeline_uses_bindless: false,
            rt_regions: None,
            state: AtomicCell::new(VkCommandBufferState::Ready),
            descriptor_manager: VkBindingManager::new(device),
            is_in_render_pass: false,
            query_pool: None,
        }
    }

    #[inline(always)]
    pub(crate) fn handle(&self) -> vk::CommandBuffer {
        self.cmd_buffer
    }

    #[inline(always)]
    pub(crate) fn mark_submitted(&self) {
        assert_eq!(
            self.state.swap(VkCommandBufferState::Submitted),
            VkCommandBufferState::Finished
        );
    }

    #[inline(always)]
    fn get_pipeline_layout(&self) -> &Arc<VkPipelineLayout> {
        self.bound_pipeline_layout.as_ref().expect("No pipeline bound")
    }

    #[inline(always)]
    fn is_graphics_pipeline_bound(&self) -> bool {
        self.bound_pipeline_shader_stages.contains(vk::ShaderStageFlags::VERTEX)
    }

    #[inline(always)]
    fn is_mesh_graphics_pipeline_bound(&self) -> bool {
        self.bound_pipeline_shader_stages.contains(vk::ShaderStageFlags::MESH_EXT)
    }

    #[inline(always)]
    fn is_ray_tracing_pipeline_bound(&self) -> bool {
        self.bound_pipeline_shader_stages.contains(vk::ShaderStageFlags::RAYGEN_KHR)
    }

    #[inline(always)]
    fn is_compute_pipeline_bound(&self) -> bool {
        self.bound_pipeline_shader_stages.contains(vk::ShaderStageFlags::COMPUTE)
    }

    #[inline(always)]
    fn pipeline_bind_point(&self) -> vk::PipelineBindPoint {
        if self.is_graphics_pipeline_bound() || self.is_mesh_graphics_pipeline_bound() {
            vk::PipelineBindPoint::GRAPHICS
        } else if self.is_compute_pipeline_bound() {
            vk::PipelineBindPoint::COMPUTE
        } else if self.is_ray_tracing_pipeline_bound() {
            vk::PipelineBindPoint::RAY_TRACING_KHR
        } else {
            panic!("No pipeline bound")
        }
    }
}

impl gpu::CommandBuffer<VkBackend> for VkCommandBuffer {
    unsafe fn set_pipeline(&mut self, pipeline: gpu::PipelineBinding<VkBackend>) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        self.rt_regions = None;

        match &pipeline {
            gpu::PipelineBinding::Graphics(graphics_pipeline) => {
                let vk_pipeline = graphics_pipeline.handle();
                unsafe {
                    self.device.cmd_bind_pipeline(
                        self.cmd_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        vk_pipeline,
                    );
                }

                self.bound_pipeline_layout = Some(graphics_pipeline.layout().clone());
                self.bound_pipeline_uses_bindless = graphics_pipeline.uses_bindless_texture_set();
                self.bound_pipeline_shader_stages = graphics_pipeline.shader_stages();

                if graphics_pipeline.uses_bindless_texture_set()
                    && !self.device.features_12.descriptor_indexing == vk::TRUE
                {
                    panic!(
                        "Tried to use pipeline which uses bindless texture descriptor set. The current Vulkan device does not support this."
                    );
                }
            }
            gpu::PipelineBinding::MeshGraphics(graphics_pipeline) => {
                let vk_pipeline = graphics_pipeline.handle();
                unsafe {
                    self.device.cmd_bind_pipeline(
                        self.cmd_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        vk_pipeline,
                    );
                }

                self.bound_pipeline_layout = Some(graphics_pipeline.layout().clone());
                self.bound_pipeline_uses_bindless = graphics_pipeline.uses_bindless_texture_set();
                self.bound_pipeline_shader_stages = graphics_pipeline.shader_stages();

                if graphics_pipeline.uses_bindless_texture_set()
                    && !self.device.features_12.descriptor_indexing == vk::TRUE
                {
                    panic!(
                        "Tried to use pipeline which uses bindless texture descriptor set. The current Vulkan device does not support this."
                    );
                }
            }
            gpu::PipelineBinding::Compute(compute_pipeline) => {
                let vk_pipeline = compute_pipeline.handle();
                unsafe {
                    self.device.cmd_bind_pipeline(
                        self.cmd_buffer,
                        vk::PipelineBindPoint::COMPUTE,
                        vk_pipeline,
                    );
                }

                self.bound_pipeline_layout = Some(compute_pipeline.layout().clone());
                self.bound_pipeline_uses_bindless = compute_pipeline.uses_bindless_texture_set();
                self.bound_pipeline_shader_stages = compute_pipeline.shader_stages();

                if compute_pipeline.uses_bindless_texture_set()
                    && !self.device.features_12.descriptor_indexing == vk::TRUE
                {
                    panic!(
                        "Tried to use pipeline which uses bindless texture descriptor set. The current Vulkan device does not support this."
                    );
                }
            }
            gpu::PipelineBinding::RayTracing(rt_pipeline) => {
                let vk_pipeline = rt_pipeline.handle();
                unsafe {
                    self.device.cmd_bind_pipeline(
                        self.cmd_buffer,
                        vk::PipelineBindPoint::RAY_TRACING_KHR,
                        vk_pipeline,
                    );
                }

                self.bound_pipeline_layout = Some(rt_pipeline.layout().clone());
                self.bound_pipeline_uses_bindless = rt_pipeline.uses_bindless_texture_set();
                self.bound_pipeline_shader_stages = rt_pipeline.shader_stages();

                self.rt_regions = Some(VkRayTracingBufferRegions {
                    miss_sbt_region: rt_pipeline.miss_sbt_region().clone(),
                    closest_hit_sbt_region: rt_pipeline.closest_hit_sbt_region().clone(),
                    raygen_sbt_region: rt_pipeline.raygen_sbt_region().clone(),
                });

                if rt_pipeline.uses_bindless_texture_set()
                    && !self.device.features_12.descriptor_indexing == vk::TRUE
                {
                    panic!(
                        "Tried to use pipeline which uses bindless texture descriptor set. The current Vulkan device does not support this."
                    );
                }
            }
        };
        self.descriptor_manager.mark_all_dirty();
    }

    unsafe fn end_render_pass(&mut self) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_in_render_pass);
        self.bound_pipeline_shader_stages = vk::ShaderStageFlags::empty();
        self.bound_pipeline_layout = None;
        self.bound_pipeline_layout = None;
        unsafe {
            self.device.cmd_end_rendering(self.cmd_buffer);
        }
        self.is_in_render_pass = false;
    }

    unsafe fn set_vertex_buffer(&mut self, index: u32, vertex_buffer: &VkBuffer, offset: u64) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        unsafe {
            self.device.cmd_bind_vertex_buffers(
                self.cmd_buffer,
                index,
                &[vertex_buffer.handle()],
                &[offset as u64],
            );
        }
    }

    unsafe fn set_index_buffer(
        &mut self,
        index_buffer: &VkBuffer,
        offset: u64,
        format: gpu::IndexFormat,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        unsafe {
            self.device.cmd_bind_index_buffer(
                self.cmd_buffer,
                index_buffer.handle(),
                offset,
                index_format_to_vk(format),
            );
        }
    }

    unsafe fn set_viewports(&mut self, viewports: &[gpu::Viewport]) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        unsafe {
            for (i, viewport) in viewports.iter().enumerate() {
                self.device.cmd_set_viewport(
                    self.cmd_buffer,
                    i as u32,
                    &[vk::Viewport {
                        x: viewport.position.x,
                        y: viewport.position.y + viewport.extent.y,
                        width: viewport.extent.x,
                        height: -viewport.extent.y,
                        min_depth: viewport.min_depth,
                        max_depth: viewport.max_depth,
                    }],
                );
            }
        }
    }

    unsafe fn set_scissors(&mut self, scissors: &[gpu::Scissor]) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        unsafe {
            let vk_scissors: Vec<vk::Rect2D> = scissors
                .iter()
                .map(|scissor| vk::Rect2D {
                    offset: vk::Offset2D {
                        x: scissor.position.x,
                        y: scissor.position.y,
                    },
                    extent: vk::Extent2D {
                        width: scissor.extent.x,
                        height: scissor.extent.y,
                    },
                })
                .collect();
            self.device
                .cmd_set_scissor(self.cmd_buffer, 0, &vk_scissors);
        }
    }

    unsafe fn draw(
        &mut self,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        unsafe {
            self.device.cmd_draw(
                self.cmd_buffer,
                vertex_count,
                instance_count,
                first_vertex,
                first_instance,
            );
        }
    }

    unsafe fn draw_indexed(
        &mut self,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        vertex_offset: i32,
        first_instance: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        unsafe {
            self.device.cmd_draw_indexed(
                self.cmd_buffer,
                index_count,
                instance_count,
                first_index,
                vertex_offset,
                first_instance,
            );
        }
    }

    unsafe fn bind_sampling_view(
        &mut self,
        frequency: gpu::BindingFrequency,
        binding: u32,
        texture: &VkTextureView,
        texture_layout: TextureLayout,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::SampledTexture(VkTextureBindingInfo {
                view: texture.view_handle(),
                layout: texture_layout_to_image_layout(texture_layout),
            }),
        );
    }

    unsafe fn bind_uniform_buffer(
        &mut self,
        frequency: gpu::BindingFrequency,
        binding: u32,
        buffer: &VkBuffer,
        offset: u64,
        length: u64,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert_ne!(length, 0);
        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::UniformBuffer(VkBufferBindingInfo {
                buffer: buffer.handle(),
                offset,
                length: if length == gpu::WHOLE_BUFFER {
                    buffer.info().size - offset
                } else {
                    length
                },
            }),
        );
    }

    unsafe fn bind_uniform_buffer_array(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        buffers: &[BufferArrayEntry<VkBackend>],
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert_ne!(buffers.len(), 0);

        let vk_bindings: SmallVec<[VkBufferBindingInfo; 4]> = buffers
            .iter()
            .map(|b| VkBufferBindingInfo {
                buffer: b.buffer.handle(),
                offset: b.offset,
                length: if b.length == gpu::WHOLE_BUFFER {
                    b.buffer.info().size - b.offset
                } else {
                    b.length
                },
            })
            .collect();

        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::UniformBufferArray(&vk_bindings),
        );
    }

    unsafe fn bind_storage_buffer(
        &mut self,
        frequency: gpu::BindingFrequency,
        binding: u32,
        buffer: &VkBuffer,
        offset: u64,
        length: u64,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert_ne!(length, 0);
        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::StorageBuffer(VkBufferBindingInfo {
                buffer: buffer.handle(),
                offset,
                length: if length == gpu::WHOLE_BUFFER {
                    buffer.info().size - offset
                } else {
                    length
                },
            }),
        );
    }

    unsafe fn bind_storage_buffer_array(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        buffers: &[BufferArrayEntry<VkBackend>],
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert_ne!(buffers.len(), 0);

        let vk_bindings: SmallVec<[VkBufferBindingInfo; 4]> = buffers
            .iter()
            .map(|b| VkBufferBindingInfo {
                buffer: b.buffer.handle(),
                offset: b.offset,
                length: if b.length == gpu::WHOLE_BUFFER {
                    b.buffer.info().size - b.offset
                } else {
                    b.length
                },
            })
            .collect();

        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::StorageBufferArray(&vk_bindings),
        );
    }

    unsafe fn bind_storage_view(
        &mut self,
        frequency: gpu::BindingFrequency,
        binding: u32,
        texture: &VkTextureView,
        texture_layout: TextureLayout,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::StorageTexture(VkTextureBindingInfo { view: texture.view_handle(), layout: texture_layout_to_image_layout(texture_layout) }),
        );
    }

    unsafe fn bind_sampler(
        &mut self,
        frequency: gpu::BindingFrequency,
        binding: u32,
        sampler: &VkSampler,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::Sampler(sampler.handle()),
        );
    }

    unsafe fn clear_binding(&mut self, frequency: gpu::BindingFrequency, binding: u32) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        self.descriptor_manager
            .bind(frequency, binding, VkBoundResourceRef::None);
    }

    unsafe fn clear_all_bindings(&mut self, frequency: BindingFrequency) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        self.descriptor_manager.clear_all_bindings(frequency);
    }

    unsafe fn finish_binding(&mut self, pool: &mut VkCommandPool) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);

        let mut offsets = SmallVec::<[u32; 16]>::new();
        let mut descriptor_sets =
            SmallVec::<[vk::DescriptorSet; gpu::TOTAL_SET_COUNT as usize]>::new();
        let mut base_index = 0;

        let pipeline_layout = self.get_pipeline_layout().clone();
        let bind_point = self.pipeline_bind_point();

        let finished_sets =
            self.descriptor_manager
                .finish(pipeline_layout.as_ref(), &mut pool.caches);
        for (index, set_option) in finished_sets.iter().enumerate() {
            match set_option {
                None => {
                    if !descriptor_sets.is_empty() {
                        unsafe {
                            self.device.cmd_bind_descriptor_sets(
                                self.cmd_buffer,
                                bind_point,
                                pipeline_layout.handle(),
                                base_index,
                                &descriptor_sets,
                                &offsets,
                            );
                            offsets.clear();
                            descriptor_sets.clear();
                        }
                    }
                    base_index = index as u32 + 1;
                }
                Some(set_binding) => {
                    descriptor_sets.push(set_binding.set.handle());
                    for offset in &set_binding.dynamic_offsets {
                        offsets.push(*offset as u32);
                    }
                }
            }
        }

        if !descriptor_sets.is_empty()
            && base_index + descriptor_sets.len() as u32 != gpu::NON_BINDLESS_SET_COUNT
        {
            unsafe {
                self.device.cmd_bind_descriptor_sets(
                    self.cmd_buffer,
                    bind_point,
                    pipeline_layout.handle(),
                    base_index,
                    &descriptor_sets,
                    &offsets,
                );
            }
            offsets.clear();
            descriptor_sets.clear();
            base_index = gpu::BINDLESS_TEXTURE_SET_INDEX;
        }

        if self.bound_pipeline_uses_bindless {
            let bindless_texture_descriptor_set =
                self.shared.bindless_texture_descriptor_set().expect(
                    "Shader requires support for bindless resources which device does not support.",
                );
            descriptor_sets.push(bindless_texture_descriptor_set.descriptor_set_handle());
        }

        if !descriptor_sets.is_empty() {
            unsafe {
                self.device.cmd_bind_descriptor_sets(
                    self.cmd_buffer,
                    bind_point,
                    pipeline_layout.handle(),
                    base_index,
                    &descriptor_sets,
                    &offsets,
                );
            }
        }
    }

    unsafe fn set_stencil_reference(&mut self, reference: u32) {
        unsafe {
            self.device.cmd_set_stencil_reference(
                self.cmd_buffer,
                vk::StencilFaceFlags::FRONT_AND_BACK,
                reference,
            );
        }
    }

    unsafe fn begin_label(&mut self, label: &str) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        let label_cstring = CString::new(label).unwrap();
        if let Some(debug_utils) = self.device.debug_utils.as_ref() {
            unsafe {
                debug_utils.cmd_begin_debug_utils_label(
                    self.cmd_buffer,
                    &vk::DebugUtilsLabelEXT {
                        p_label_name: label_cstring.as_ptr(),
                        color: [0.0f32; 4],
                        ..Default::default()
                    },
                );
            }
        }
    }

    unsafe fn end_label(&mut self) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        if let Some(debug_utils) = self.device.debug_utils.as_ref() {
            unsafe {
                debug_utils.cmd_end_debug_utils_label(self.cmd_buffer);
            }
        }
    }

    unsafe fn dispatch(&mut self, group_count_x: u32, group_count_y: u32, group_count_z: u32) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(!self.is_in_render_pass);
        debug_assert!(self.is_compute_pipeline_bound());
        unsafe {
            self.device
                .cmd_dispatch(self.cmd_buffer, group_count_x, group_count_y, group_count_z);
        }
    }

    unsafe fn dispatch_indirect(&mut self, buffer: &VkBuffer, offset: u64) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(!self.is_in_render_pass);
        debug_assert!(self.is_compute_pipeline_bound());
        unsafe {
            self.device
                .cmd_dispatch_indirect(self.cmd_buffer, buffer.handle(), offset);
        }
    }

    unsafe fn blit(
        &mut self,
        src_texture: &VkTexture,
        src_subresource: TextureSubresource,
        src_layout: TextureLayout,
        dst_texture: &VkTexture,
        dst_subresource: TextureSubresource,
        dst_layout: TextureLayout,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(!self.is_in_render_pass);
        let src_info = src_texture.info();
        let dst_info = dst_texture.info();

        unsafe {
            self.device.cmd_blit_image(
                self.cmd_buffer,
                src_texture.handle(),
                texture_layout_to_image_layout(src_layout),
                dst_texture.handle(),
                texture_layout_to_image_layout(dst_layout),
                &[vk::ImageBlit {
                    src_subresource: vk::ImageSubresourceLayers {
                        aspect_mask: aspect_mask_from_format(src_info.format),
                        mip_level: src_subresource.mip_level,
                        base_array_layer: src_subresource.array_layer,
                        layer_count: 1,
                    },
                    src_offsets: [
                        vk::Offset3D { x: 0, y: 0, z: 0 },
                        vk::Offset3D {
                            x: src_info.width as i32,
                            y: src_info.height as i32,
                            z: src_info.depth as i32,
                        },
                    ],
                    dst_subresource: vk::ImageSubresourceLayers {
                        aspect_mask: aspect_mask_from_format(dst_info.format),
                        mip_level: dst_subresource.mip_level,
                        base_array_layer: dst_subresource.array_layer,
                        layer_count: 1,
                    },
                    dst_offsets: [
                        vk::Offset3D { x: 0, y: 0, z: 0 },
                        vk::Offset3D {
                            x: dst_info.width as i32,
                            y: dst_info.height as i32,
                            z: dst_info.depth as i32,
                        },
                    ],
                }],
                vk::Filter::LINEAR,
            );
        }
    }

    unsafe fn barrier(&mut self, barriers: &[gpu::Barrier<VkBackend>]) {
        let mut pending_image_barriers =
            SmallVec::<[vk::ImageMemoryBarrier2; 4]>::with_capacity(barriers.len());
        let mut pending_buffer_barriers =
            SmallVec::<[vk::BufferMemoryBarrier2; 4]>::with_capacity(barriers.len());
        let mut pending_memory_barriers = <[vk::MemoryBarrier2; 2]>::default();

        pending_image_barriers.resize(barriers.len(), Default::default());
        pending_buffer_barriers.resize(barriers.len(), Default::default());

        let dependency_info_opt = barriers_to_vk(
            &self.device,
            barriers,
            &mut pending_image_barriers,
            &mut pending_buffer_barriers,
            &mut pending_memory_barriers,
        );

        if dependency_info_opt.is_none() {
            return;
        }
        let dependency_info = dependency_info_opt.unwrap();

        const FULL_BARRIER: bool = false; // IN CASE OF EMERGENCY, SET TO TRUE
        if FULL_BARRIER {
            let full_memory_barrier = vk::MemoryBarrier2 {
                src_stage_mask: vk::PipelineStageFlags2::ALL_COMMANDS,
                dst_stage_mask: vk::PipelineStageFlags2::ALL_COMMANDS,
                src_access_mask: vk::AccessFlags2::MEMORY_WRITE,
                dst_access_mask: vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
                ..Default::default()
            };
            let dependency_info = vk::DependencyInfo {
                buffer_memory_barrier_count: 0,
                memory_barrier_count: 1,
                p_memory_barriers: &full_memory_barrier as *const vk::MemoryBarrier2,
                ..dependency_info
            };
            unsafe {
                self.device
                    .cmd_pipeline_barrier2(self.cmd_buffer, &dependency_info);
            }
            return;
        }
        unsafe {
            self.device
                .cmd_pipeline_barrier2(self.cmd_buffer, &dependency_info);
        }
    }

    unsafe fn begin_render_pass(
        &mut self,
        renderpass_begin_info: &gpu::RenderPassBeginInfo<VkBackend>,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        self.bound_pipeline_layout = None;
        self.bound_pipeline_shader_stages = vk::ShaderStageFlags::empty();
        self.bound_pipeline_uses_bindless = false;
        self.rt_regions = None;

        begin_render_pass(self.device.as_ref(), self.cmd_buffer, renderpass_begin_info);
        self.is_in_render_pass = true;
    }

    unsafe fn create_bottom_level_acceleration_structure(
        &mut self,
        info: &gpu::BottomLevelAccelerationStructureInfo<VkBackend>,
        size: u64,
        target_buffer: &VkBuffer,
        target_buffer_offset: u64,
        scratch_buffer: &VkBuffer,
        scratch_buffer_offset: u64,
    ) -> VkAccelerationStructure {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(!self.is_in_render_pass);
        let acceleration_structure = VkAccelerationStructure::new_bottom_level(
            &self.device,
            info,
            size,
            target_buffer,
            target_buffer_offset,
            scratch_buffer,
            scratch_buffer_offset,
            &self.handle(),
        );
        acceleration_structure
    }

    unsafe fn upload_top_level_instances(
        &mut self,
        instances: &[gpu::AccelerationStructureInstance<VkBackend>],
        target_buffer: &VkBuffer,
        target_buffer_offset: u64,
    ) {
        unsafe {
            VkAccelerationStructure::upload_top_level_instances(
                target_buffer,
                target_buffer_offset,
                instances,
            )
        }
    }

    unsafe fn create_top_level_acceleration_structure(
        &mut self,
        info: &gpu::TopLevelAccelerationStructureInfo<VkBackend>,
        size: u64,
        target_buffer: &VkBuffer,
        target_buffer_offset: u64,
        scratch_buffer: &VkBuffer,
        scratch_buffer_offset: u64,
    ) -> VkAccelerationStructure {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(!self.is_in_render_pass);
        let acceleration_structure = VkAccelerationStructure::new_top_level(
            &self.device,
            info,
            size,
            target_buffer,
            target_buffer_offset,
            scratch_buffer,
            scratch_buffer_offset,
            &self.handle(),
        );
        acceleration_structure
    }

    unsafe fn trace_ray(&mut self, width: u32, height: u32, depth: u32) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(!self.is_in_render_pass);

        let regions = self.rt_regions.as_ref().expect("No RT pipeline bound.");

        let rt = self.device.rt.as_ref().unwrap();
        let rt_pipelines_device = rt.rt_pipelines.as_ref().unwrap();
        unsafe {
            rt_pipelines_device.cmd_trace_rays(
                self.cmd_buffer,
                &regions.raygen_sbt_region,
                &regions.miss_sbt_region,
                &regions.closest_hit_sbt_region,
                &vk::StridedDeviceAddressRegionKHR::default(),
                width,
                height,
                depth,
            );
        }
    }

    unsafe fn bind_acceleration_structure(
        &mut self,
        frequency: gpu::BindingFrequency,
        binding: u32,
        acceleration_structure: &VkAccelerationStructure,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::AccelerationStructure(acceleration_structure.handle()),
        );
    }

    unsafe fn bind_storage_view_array(
        &mut self,
        frequency: gpu::BindingFrequency,
        binding: u32,
        textures: &[&VkTextureView],
        texture_layout: TextureLayout,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        let handles: SmallVec<[VkTextureBindingInfo; 8]> =
            textures.iter().map(|tv| VkTextureBindingInfo { view: tv.view_handle(), layout: texture_layout_to_image_layout(texture_layout) }).collect();
        self.descriptor_manager.bind(
            frequency,
            binding,
            VkBoundResourceRef::StorageTextureArray(&handles),
        );
    }

    unsafe fn draw_indexed_indirect(
        &mut self,
        draw_buffer: &VkBuffer,
        draw_buffer_offset: u64,
        draw_count: u32,
        stride: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        unsafe {
            if self.device.features.multi_draw_indirect == vk::TRUE {
                self.device.cmd_draw_indexed_indirect(
                    self.cmd_buffer,
                    draw_buffer.handle(),
                    draw_buffer_offset as u64,
                    draw_count,
                    stride,
                );
            } else {
                for i in 0..(draw_count as u64) {
                    self.device.cmd_draw_indexed_indirect(
                        self.cmd_buffer,
                        draw_buffer.handle(),
                        draw_buffer_offset + (stride as u64) * i,
                        1,
                        stride,
                    );
                }
            }
        }
    }

    unsafe fn draw_indexed_indirect_count(
        &mut self,
        draw_buffer: &VkBuffer,
        draw_buffer_offset: u64,
        count_buffer: &VkBuffer,
        count_buffer_offset: u64,
        max_draw_count: u32,
        stride: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        debug_assert!(self.device.features_12.draw_indirect_count == vk::TRUE);
        unsafe {
            self.device.cmd_draw_indexed_indirect_count(
                self.cmd_buffer,
                draw_buffer.handle(),
                draw_buffer_offset as u64,
                count_buffer.handle(),
                count_buffer_offset as u64,
                max_draw_count,
                stride,
            );
        }
    }

    unsafe fn draw_indirect(
        &mut self,
        draw_buffer: &VkBuffer,
        draw_buffer_offset: u64,
        draw_count: u32,
        stride: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        unsafe {
            if self.device.features.multi_draw_indirect == vk::TRUE {
                self.device.cmd_draw_indirect(
                    self.cmd_buffer,
                    draw_buffer.handle(),
                    draw_buffer_offset as u64,
                    draw_count,
                    stride,
                );
            } else {
                for i in 0..(draw_count as u64) {
                    self.device.cmd_draw_indirect(
                        self.cmd_buffer,
                        draw_buffer.handle(),
                        draw_buffer_offset + (stride as u64) * i,
                        1,
                        stride,
                    );
                }
            }
        }
    }

    unsafe fn draw_indirect_count(
        &mut self,
        draw_buffer: &VkBuffer,
        draw_buffer_offset: u64,
        count_buffer: &VkBuffer,
        count_buffer_offset: u64,
        max_draw_count: u32,
        stride: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        debug_assert!(self.device.features_12.draw_indirect_count == vk::TRUE);
        unsafe {
            self.device.cmd_draw_indirect_count(
                self.cmd_buffer,
                draw_buffer.handle(),
                draw_buffer_offset,
                count_buffer.handle(),
                count_buffer_offset,
                max_draw_count,
                stride,
            );
        }
    }

    unsafe fn draw_mesh_tasks(
        &mut self,
        group_count_x: u32,
        group_count_y: u32,
        group_count_z: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_mesh_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        let mesh_shader_device = &self.device.mesh_shader.as_ref().unwrap().mesh_shader;
        unsafe {
            mesh_shader_device.cmd_draw_mesh_tasks(
                self.cmd_buffer,
                group_count_x,
                group_count_y,
                group_count_z,
            );
        }
    }

    unsafe fn draw_mesh_tasks_indirect(
        &mut self,
        draw_buffer: &VkBuffer,
        draw_buffer_offset: u64,
        draw_count: u32,
        stride: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_mesh_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        let mesh_shader_device = &self.device.mesh_shader.as_ref().unwrap().mesh_shader;
        unsafe {
            if self.device.features.multi_draw_indirect == vk::TRUE {
                mesh_shader_device.cmd_draw_mesh_tasks_indirect(
                    self.cmd_buffer,
                    draw_buffer.handle(),
                    draw_buffer_offset as u64,
                    draw_count,
                    stride,
                );
            } else {
                for i in 0..(draw_count as u64) {
                    mesh_shader_device.cmd_draw_mesh_tasks_indirect(
                        self.cmd_buffer,
                        draw_buffer.handle(),
                        draw_buffer_offset + (stride as u64) * i,
                        1,
                        stride,
                    );
                }
            }
        }
    }

    unsafe fn draw_mesh_tasks_indirect_count(
        &mut self,
        draw_buffer: &VkBuffer,
        draw_buffer_offset: u64,
        count_buffer: &VkBuffer,
        count_buffer_offset: u64,
        max_draw_count: u32,
        stride: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(self.is_mesh_graphics_pipeline_bound());
        debug_assert!(self.is_in_render_pass);
        debug_assert!(self.device.features_12.draw_indirect_count == vk::TRUE);
        let mesh_shader_device = &self.device.mesh_shader.as_ref().unwrap().mesh_shader;
        unsafe {
            mesh_shader_device.cmd_draw_mesh_tasks_indirect_count(
                self.cmd_buffer,
                draw_buffer.handle(),
                draw_buffer_offset,
                count_buffer.handle(),
                count_buffer_offset,
                max_draw_count,
                stride,
            );
        }
    }

    unsafe fn set_push_constant_data(
        &mut self,
        data: *const c_void,
        length: u64,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        let pipeline_layout = self.get_pipeline_layout();

        let range = pipeline_layout
            .push_constant_range();

        debug_assert_ne!(range.size, 0);
        debug_assert_ne!(range.stage_flags & self.bound_pipeline_shader_stages, vk::ShaderStageFlags::empty());

        let data_u8: &[u8] = unsafe { std::slice::from_raw_parts(data as *const u8, length as usize) };
        let len = data_u8.len().min(range.size as usize);

        if cfg!(debug_assertions) {
            /*if data_u8.len() != range.size as usize {
                log::warn!(
                    "Mismatching sizes in set_push_constant_data with type: {:?}. Type size: {:?}, push constant range size: {:?}",
                    std::any::type_name::<T>(),
                    data_u8.len(),
                    range.size
                );
            }*/
            if len % 4 != 0 {
                log::error!(
                    "Push constant size is not aligned to 4. Size: {:?}",
                    len
                );
            }
        }
        unsafe {
            self.device.cmd_push_constants(
                self.cmd_buffer,
                pipeline_layout.handle(),
                range.stage_flags,
                0,
                &data_u8[..len],
            );
        }
    }

    unsafe fn copy_clear_texture(
        &mut self,
        texture: &VkTexture,
        texture_subresource: TextureSubresource,
        texture_layout: TextureLayout,
        values: [u32; 4],
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(!self.is_in_render_pass);

        let aspect_mask = aspect_mask_from_format(texture.info().format);

        let range = vk::ImageSubresourceRange {
            aspect_mask,
            base_mip_level: texture_subresource.mip_level,
            level_count: 1,
            base_array_layer: texture_subresource.array_layer,
            layer_count: 1,
        };

        unsafe {
            if aspect_mask.intersects(vk::ImageAspectFlags::DEPTH)
                || aspect_mask.intersects(vk::ImageAspectFlags::STENCIL)
            {
                self.device.cmd_clear_depth_stencil_image(
                    self.cmd_buffer,
                    texture.handle(),
                    texture_layout_to_image_layout(texture_layout),
                    &vk::ClearDepthStencilValue {
                        depth: values[0] as f32,
                        stencil: values[1],
                    },
                    &[range],
                );
            } else {
                self.device.cmd_clear_color_image(
                    self.cmd_buffer,
                    texture.handle(),
                    texture_layout_to_image_layout(texture_layout),
                    &vk::ClearColorValue { uint32: values },
                    &[range],
                );
            }
        }
    }

    unsafe fn copy_clear_buffer(
        &mut self,
        buffer: &VkBuffer,
        offset: u64,
        length_in_u32s: u64,
        value: u32,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        debug_assert!(!self.is_in_render_pass);

        let length_in_bytes = if length_in_u32s == gpu::WHOLE_BUFFER {
            debug_assert_eq!((buffer.info().size - offset) % 4, 0);
            buffer.info().size - offset
        } else {
            length_in_u32s * 4
        };
        debug_assert!(buffer.info().size - offset >= length_in_bytes);
        debug_assert_eq!(length_in_bytes % 4, 0);
        unsafe {
            self.device.cmd_fill_buffer(
                self.cmd_buffer,
                buffer.handle(),
                offset,
                length_in_bytes,
                value,
            );
        }
    }

    unsafe fn begin(&mut self) {
        self.state.store(VkCommandBufferState::Recording);

        unsafe {
            self.device
                .begin_command_buffer(
                    self.cmd_buffer,
                    &vk::CommandBufferBeginInfo {
                        flags: vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
    }

    unsafe fn copy_buffer(
        &mut self,
        src: &VkBuffer,
        dst: &VkBuffer,
        region: &gpu::BufferCopyRegion,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        let copy = vk::BufferCopy2 {
            src_offset: region.src_offset,
            dst_offset: region.dst_offset,
            size: region
                .size
                .min(src.info().size - region.src_offset)
                .min(dst.info().size - region.dst_offset),
            ..Default::default()
        };
        unsafe {
            self.device
                .cmd_copy_buffer2(self.cmd_buffer, &CopyBufferInfo2 {
                    src_buffer: src.handle(),
                    dst_buffer: dst.handle(),
                    p_regions: &copy as *const vk::BufferCopy2,
                    region_count: 1,
                    ..Default::default()
                });
        }
    }

    unsafe fn copy_buffer_to_texture(
        &mut self,
        src: &VkBuffer,
        dst: &VkTexture,
        dst_layout: TextureLayout,
        region: &gpu::BufferTextureCopyRegion,
    ) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        let format = dst.info().format;
        let texels_width = if region.buffer_row_pitch != 0 {
            (region.buffer_row_pitch as u32) * format.block_size().x / format.element_size()
        } else {
            0
        };
        let texels_height = if region.buffer_slice_pitch != 0 {
            (region.buffer_slice_pitch as u32) / texels_width * format.block_size().y
                / format.element_size()
        } else {
            0
        };

        let copy = vk::BufferImageCopy2 {
            image_subresource: texture_subresource_to_vk_layers(
                &region.texture_subresource,
                format,
                1,
            ),
            buffer_offset: region.buffer_offset,
            buffer_row_length: texels_width,
            buffer_image_height: texels_height,
            image_offset: vk::Offset3D {
                x: region.texture_offset.x as i32,
                y: region.texture_offset.y as i32,
                z: region.texture_offset.z as i32,
            },
            image_extent: vk::Extent3D {
                width: region.texture_extent.x,
                height: region.texture_extent.y,
                depth: region.texture_extent.z,
            },
            ..Default::default()
        };
        unsafe {
            self.device.cmd_copy_buffer_to_image2(
                self.cmd_buffer,
                &CopyBufferToImageInfo2 {
                    src_buffer: src.handle(),
                    dst_image: dst.handle(),
                    dst_image_layout: texture_layout_to_image_layout(dst_layout),
                    p_regions: &copy as *const vk::BufferImageCopy2,
                    region_count: 1,
                    ..Default::default()
                },
            );
        }
    }

    unsafe fn copy_texture(
        &mut self,
        src: &VkTexture,
        src_subresource: TextureSubresource,
        src_layout: TextureLayout,
        src_offset: Vec3UI,
        dst: &VkTexture,
        dst_subresource: TextureSubresource,
        dst_layout: TextureLayout,
        dst_offset: Vec3UI,
        extent: Vec3UI,
    ) {
        let copy = vk::ImageCopy2 {
            src_subresource: texture_subresource_to_vk_layers(
                &src_subresource,
                src.info().format,
                1,
            ),
            dst_subresource: texture_subresource_to_vk_layers(
                &dst_subresource,
                dst.info().format,
                1,
            ),
            src_offset: vk::Offset3D {
                x: src_offset.x as i32,
                y: src_offset.y as i32,
                z: src_offset.z as i32,
            },
            dst_offset: vk::Offset3D {
                x: dst_offset.x as i32,
                y: dst_offset.y as i32,
                z: dst_offset.z as i32,
            },
            extent: vk::Extent3D {
                width: extent.x,
                height: extent.y,
                depth: extent.z,
            },
            ..Default::default()
        };
        unsafe {
            self.device.cmd_copy_image2(
                self.cmd_buffer,
                &vk::CopyImageInfo2 {
                    src_image: src.handle(),
                    src_image_layout: texture_layout_to_image_layout(src_layout),
                    dst_image: dst.handle(),
                    dst_image_layout: texture_layout_to_image_layout(dst_layout),
                    p_regions: &copy as *const vk::ImageCopy2,
                    region_count: 1,
                    ..Default::default()
                }
            );
        }
    }

    unsafe fn finish(&mut self) {
        debug_assert_eq!(self.state.load(), VkCommandBufferState::Recording);
        if self.is_in_render_pass {
            unsafe {
                self.end_render_pass();
            }
        }

        self.state.store(VkCommandBufferState::Finished);
        unsafe {
            self.device.end_command_buffer(self.cmd_buffer).unwrap();
        }
    }

    unsafe fn begin_query(&mut self, index: u32) {
        unsafe {
            self.device.cmd_begin_query(
                self.cmd_buffer,
                self.query_pool.unwrap(),
                index,
                vk::QueryControlFlags::empty(),
            );
        }
    }

    unsafe fn end_query(&mut self, index: u32) {
        unsafe {
            self.device
                .cmd_end_query(self.cmd_buffer, self.query_pool.unwrap(), index);
        }
    }

    unsafe fn copy_query_results_to_buffer(
        &mut self,
        query_pool: &VkQueryPool,
        start_index: u32,
        count: u32,
        buffer: &VkBuffer,
        buffer_offset: u64,
    ) {
        unsafe {
            self.device.cmd_copy_query_pool_results(
                self.cmd_buffer,
                query_pool.handle(),
                start_index,
                count,
                buffer.handle(),
                buffer_offset as u64,
                std::mem::size_of::<u32>() as u64,
                vk::QueryResultFlags::WAIT | vk::QueryResultFlags::TYPE_64,
            );
        }
    }

    unsafe fn split_barrier_reset(&mut self, split_barrier: &VkEvent, after: BarrierSync) {
        unsafe {
            self.device.cmd_reset_event2(
                self.cmd_buffer,
                split_barrier.handle(),
                barrier_sync_to_stage(after),
            );
        }
    }

    unsafe fn split_barrier_signal(
        &mut self,
        split_barrier: &VkEvent,
        barrier: Barrier<VkBackend>,
    ) {
        let mut pending_image_barriers = SmallVec::<[vk::ImageMemoryBarrier2; 4]>::new();
        let mut pending_buffer_barriers = SmallVec::<[vk::BufferMemoryBarrier2; 4]>::new();
        let mut pending_memory_barriers = <[vk::MemoryBarrier2; 2]>::default();

        pending_image_barriers.resize(1, Default::default());
        pending_buffer_barriers.resize(1, Default::default());

        let dependency_info_opt = barriers_to_vk(
            &self.device,
            &[barrier],
            &mut pending_image_barriers,
            &mut pending_buffer_barriers,
            &mut pending_memory_barriers,
        );

        if dependency_info_opt.is_none() {
            panic!("Empty split barrier signal");
        }
        let dependency_info = dependency_info_opt.unwrap();

        const FULL_BARRIER: bool = false; // IN CASE OF EMERGENCY, SET TO TRUE
        if FULL_BARRIER {
            let full_memory_barrier = vk::MemoryBarrier2 {
                src_stage_mask: vk::PipelineStageFlags2::ALL_COMMANDS,
                dst_stage_mask: vk::PipelineStageFlags2::ALL_COMMANDS,
                src_access_mask: vk::AccessFlags2::MEMORY_WRITE,
                dst_access_mask: vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
                ..Default::default()
            };
            let dependency_info = vk::DependencyInfo {
                buffer_memory_barrier_count: 0,
                memory_barrier_count: 1,
                p_memory_barriers: &full_memory_barrier as *const vk::MemoryBarrier2,
                ..dependency_info
            };
            unsafe {
                self.device
                    .cmd_pipeline_barrier2(self.cmd_buffer, &dependency_info);
            }
            return;
        }

        unsafe {
            self.device
                .cmd_set_event2(self.cmd_buffer, split_barrier.handle(), &dependency_info);
        }
    }

    unsafe fn split_barrier_wait(&mut self, waits: &[SplitBarrierWait<VkBackend>]) {
        let mut total_barrier_count = 0;
        for wait in waits {
            total_barrier_count += wait.barrier.len();
        }

        let mut pending_image_barriers =
            SmallVec::<[vk::ImageMemoryBarrier2; 4]>::with_capacity(total_barrier_count);
        let mut pending_buffer_barriers =
            SmallVec::<[vk::BufferMemoryBarrier2; 4]>::with_capacity(total_barrier_count);
        let mut pending_memory_barriers = <[vk::MemoryBarrier2; 2]>::default();

        let mut event_handles = SmallVec::<[vk::Event; 4]>::with_capacity(waits.len());
        let mut dependency_infos =
            SmallVec::<[vk::DependencyInfo<'static>; 4]>::with_capacity(waits.len());
        let mut image_barrier_index = 0;
        let mut buffer_barrier_index = 0;
        for wait in waits {
            let dependency_info_opt = barriers_to_vk(
                &self.device,
                &wait.barrier,
                &mut pending_image_barriers[image_barrier_index..],
                &mut pending_buffer_barriers[buffer_barrier_index..],
                &mut pending_memory_barriers,
            );
            if let Some(dependency_info) = dependency_info_opt {
                image_barrier_index += dependency_info.image_memory_barrier_count as usize;
                buffer_barrier_index += dependency_info.buffer_memory_barrier_count as usize;
                dependency_infos.push(unsafe { std::mem::transmute(dependency_info) });
                event_handles.push(wait.split_barrier.handle());
            }
        }

        if dependency_infos.is_empty() {
            return;
        }

        const FULL_BARRIER: bool = false; // IN CASE OF EMERGENCY, SET TO TRUE
        if FULL_BARRIER {
            let full_memory_barrier = vk::MemoryBarrier2 {
                src_stage_mask: vk::PipelineStageFlags2::ALL_COMMANDS,
                dst_stage_mask: vk::PipelineStageFlags2::ALL_COMMANDS,
                src_access_mask: vk::AccessFlags2::MEMORY_WRITE,
                dst_access_mask: vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
                ..Default::default()
            };
            std::mem::drop(dependency_infos);
            let dependency_info = vk::DependencyInfo {
                buffer_memory_barrier_count: 0,
                memory_barrier_count: 1,
                image_memory_barrier_count: image_barrier_index as u32,
                p_image_memory_barriers: pending_image_barriers.as_ptr(),
                p_memory_barriers: &full_memory_barrier as *const vk::MemoryBarrier2,
                ..Default::default()
            };
            unsafe {
                self.device
                    .cmd_pipeline_barrier2(self.cmd_buffer, &dependency_info);
            }
            return;
        }

        unsafe {
            self.device
                .cmd_wait_events2(self.cmd_buffer, &event_handles, &dependency_infos)
        }
    }
}

fn barriers_to_vk<'a>(
    device: &RawVkDevice,
    barriers: &[Barrier<'a, VkBackend>],
    pending_image_barriers: &'a mut [vk::ImageMemoryBarrier2],
    pending_buffer_barriers: &'a mut [vk::BufferMemoryBarrier2],
    pending_memory_barriers: &'a mut [vk::MemoryBarrier2; 2],
) -> Option<vk::DependencyInfo<'a>> {
    let mut image_barrier_index: usize = 0;
    let mut buffer_barrier_index: usize = 0;

    for barrier in barriers {
        match barrier {
            gpu::Barrier::TextureBarrier {
                old_sync,
                new_sync,
                old_layout,
                new_layout,
                old_access,
                new_access,
                texture,
                range,
                queue_ownership,
            } => {
                let info = texture.info();

                let aspect_mask = aspect_mask_from_format(info.format);
                let (src_queue_family_index, dst_queue_family_index) =
                    queue_ownership_to_vk(&device, queue_ownership);

                let dst_stages =
                    barrier_sync_to_stage(*new_sync) & device.supported_pipeline_stages;
                let src_stages =
                    barrier_sync_to_stage(*old_sync) & device.supported_pipeline_stages;
                pending_image_barriers[image_barrier_index] = vk::ImageMemoryBarrier2 {
                    src_stage_mask: src_stages,
                    dst_stage_mask: dst_stages,
                    src_access_mask: barrier_access_to_access(*old_access)
                        & device.supported_access_flags,
                    dst_access_mask: barrier_access_to_access(*new_access)
                        & device.supported_access_flags,
                    old_layout: texture_layout_to_image_layout(*old_layout),
                    new_layout: texture_layout_to_image_layout(*new_layout),
                    src_queue_family_index,
                    dst_queue_family_index,
                    image: texture.handle(),
                    subresource_range: vk::ImageSubresourceRange {
                        aspect_mask,
                        base_array_layer: range.base_array_layer,
                        base_mip_level: range.base_mip_level,
                        level_count: range.mip_level_length,
                        layer_count: range.array_layer_length,
                    },
                    ..Default::default()
                };
                image_barrier_index += 1;
            }
            gpu::Barrier::BufferBarrier {
                old_sync,
                new_sync,
                old_access,
                new_access,
                buffer,
                offset,
                length,
                queue_ownership,
            } => {
                let dst_stages =
                    barrier_sync_to_stage(*new_sync) & device.supported_pipeline_stages;
                let src_stages =
                    barrier_sync_to_stage(*old_sync) & device.supported_pipeline_stages;

                let (src_queue_family_index, dst_queue_family_index) =
                    queue_ownership_to_vk(&device, queue_ownership);

                pending_buffer_barriers[buffer_barrier_index] = vk::BufferMemoryBarrier2 {
                    src_stage_mask: src_stages,
                    dst_stage_mask: dst_stages,
                    src_access_mask: barrier_access_to_access(*old_access)
                        & device.supported_access_flags,
                    dst_access_mask: barrier_access_to_access(*new_access)
                        & device.supported_access_flags,
                    src_queue_family_index,
                    dst_queue_family_index,
                    buffer: buffer.handle(),
                    offset: *offset,
                    size: (buffer.info().size - *offset).min(*length),
                    ..Default::default()
                };
                buffer_barrier_index += 1;
            }
            gpu::Barrier::GlobalBarrier {
                old_sync,
                new_sync,
                old_access,
                new_access,
            } => {
                let dst_stages =
                    barrier_sync_to_stage(*new_sync) & device.supported_pipeline_stages;
                let src_stages =
                    barrier_sync_to_stage(*old_sync) & device.supported_pipeline_stages;
                let src_access =
                    barrier_access_to_access(*old_access) & device.supported_access_flags;
                let dst_access =
                    barrier_access_to_access(*new_access) & device.supported_access_flags;

                pending_memory_barriers[0].dst_stage_mask |= dst_stages
                    & !(vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR
                        | vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_COPY_KHR);
                pending_memory_barriers[0].src_stage_mask |= src_stages
                    & !(vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR
                        | vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_COPY_KHR);
                pending_memory_barriers[0].src_access_mask |=
                    src_access & !(vk::AccessFlags2::ACCELERATION_STRUCTURE_WRITE_KHR);
                pending_memory_barriers[0].dst_access_mask |= dst_access
                    & !(vk::AccessFlags2::ACCELERATION_STRUCTURE_READ_KHR
                        | vk::AccessFlags2::ACCELERATION_STRUCTURE_WRITE_KHR);

                pending_memory_barriers[1].dst_access_mask |= dst_access
                    & (vk::AccessFlags2::ACCELERATION_STRUCTURE_READ_KHR
                        | vk::AccessFlags2::ACCELERATION_STRUCTURE_WRITE_KHR);

                if !pending_memory_barriers[1].dst_access_mask.is_empty() {
                    /*
                    VUID-VkMemoryBarrier2-dstAccessMask-06256
                    If the rayQuery feature is not enabled and dstAccessMask includes VK_ACCESS_2_ACCELERATION_STRUCTURE_READ_BIT_KHR,
                    dstStageMask must not include any of the VK_PIPELINESTAGE*_SHADER_BIT stages except VK_PIPELINE_STAGE_2_RAY_TRACING_SHADER_BIT_KHR

                    So we need to handle RT barriers separately.
                    */
                    pending_memory_barriers[1].src_stage_mask = src_stages
                        & (vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR
                            | vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_COPY_KHR);
                    pending_memory_barriers[1].src_access_mask =
                        src_access & (vk::AccessFlags2::ACCELERATION_STRUCTURE_WRITE_KHR);
                    pending_memory_barriers[1].dst_stage_mask = dst_stages
                        & (vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR
                            | vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR
                            | vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_COPY_KHR);
                }
            }
        }
    }

    let has_pending_barriers = image_barrier_index != 0
        || buffer_barrier_index != 0
        || !pending_memory_barriers[0].src_stage_mask.is_empty()
        || !pending_memory_barriers[0].dst_stage_mask.is_empty()
        || !pending_memory_barriers[1].src_stage_mask.is_empty()
        || !pending_memory_barriers[1].dst_stage_mask.is_empty();

    if !has_pending_barriers {
        return None;
    }

    Some(vk::DependencyInfo {
        image_memory_barrier_count: image_barrier_index as u32,
        p_image_memory_barriers: pending_image_barriers.as_ptr(),
        buffer_memory_barrier_count: buffer_barrier_index as u32,
        p_buffer_memory_barriers: pending_buffer_barriers.as_ptr(),
        memory_barrier_count: if pending_memory_barriers[0].src_stage_mask.is_empty()
            && pending_memory_barriers[0].dst_stage_mask.is_empty()
            && pending_memory_barriers[1].src_stage_mask.is_empty()
            && pending_memory_barriers[1].dst_stage_mask.is_empty()
        {
            0
        } else if pending_memory_barriers[1].src_stage_mask.is_empty()
            && pending_memory_barriers[1].dst_stage_mask.is_empty()
        {
            1
        } else {
            2
        },
        p_memory_barriers: pending_memory_barriers as *const vk::MemoryBarrier2,
        ..Default::default()
    })
}

fn queue_ownership_to_vk(
    device: &RawVkDevice,
    queue_ownership: &Option<QueueOwnershipTransfer>,
) -> (u32, u32) {
    let mut src_queue_family_index: u32 = vk::QUEUE_FAMILY_IGNORED;
    let mut dst_queue_family_index: u32 = vk::QUEUE_FAMILY_IGNORED;
    if let Some(queue_transfer) = queue_ownership {
        src_queue_family_index = match queue_transfer.from {
            gpu::QueueType::Graphics => device.graphics_queue_info.queue_family_index as u32,
            gpu::QueueType::Compute => {
                if let Some(info) = device.compute_queue_info.as_ref() {
                    info.queue_family_index as u32
                } else {
                    vk::QUEUE_FAMILY_IGNORED
                }
            }
            gpu::QueueType::Transfer => {
                if let Some(info) = device.transfer_queue_info.as_ref() {
                    info.queue_family_index as u32
                } else {
                    vk::QUEUE_FAMILY_IGNORED
                }
            }
        };
        dst_queue_family_index = match queue_transfer.to {
            gpu::QueueType::Graphics => device.graphics_queue_info.queue_family_index as u32,
            gpu::QueueType::Compute => {
                if let Some(info) = device.compute_queue_info.as_ref() {
                    info.queue_family_index as u32
                } else {
                    vk::QUEUE_FAMILY_IGNORED
                }
            }
            gpu::QueueType::Transfer => {
                if let Some(info) = device.transfer_queue_info.as_ref() {
                    info.queue_family_index as u32
                } else {
                    vk::QUEUE_FAMILY_IGNORED
                }
            }
        };
    }
    if src_queue_family_index == vk::QUEUE_FAMILY_IGNORED
        || dst_queue_family_index == vk::QUEUE_FAMILY_IGNORED
    {
        src_queue_family_index = vk::QUEUE_FAMILY_IGNORED;
        dst_queue_family_index = vk::QUEUE_FAMILY_IGNORED;
    }

    (src_queue_family_index, dst_queue_family_index)
}

pub(super) fn barrier_sync_to_stage(sync: gpu::BarrierSync) -> vk::PipelineStageFlags2 {
    let mut stages = vk::PipelineStageFlags2::NONE;
    if sync.contains(gpu::BarrierSync::COMPUTE_SHADER) {
        stages |= vk::PipelineStageFlags2::COMPUTE_SHADER;
    }
    if sync.contains(gpu::BarrierSync::COPY) {
        stages |= vk::PipelineStageFlags2::COPY;
    }
    if sync.contains(gpu::BarrierSync::CLEAR) {
        stages |= vk::PipelineStageFlags2::CLEAR;
    }
    if sync.contains(gpu::BarrierSync::BLIT) {
        stages |= vk::PipelineStageFlags2::BLIT;
    }
    if sync.contains(gpu::BarrierSync::EARLY_DEPTH) {
        stages |= vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS;
    }
    if sync.contains(gpu::BarrierSync::FRAGMENT_SHADER) {
        stages |= vk::PipelineStageFlags2::FRAGMENT_SHADER;
    }
    if sync.contains(gpu::BarrierSync::INDIRECT) {
        stages |= vk::PipelineStageFlags2::DRAW_INDIRECT;
    }
    if sync.contains(gpu::BarrierSync::LATE_DEPTH) {
        stages |= vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS;
    }
    if sync.contains(gpu::BarrierSync::RENDER_TARGET) {
        stages |= vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT;
    }
    if sync.contains(gpu::BarrierSync::RESOLVE) {
        stages |= vk::PipelineStageFlags2::RESOLVE;
    }
    if sync.contains(gpu::BarrierSync::VERTEX_INPUT) {
        stages |= vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT;
    }
    if sync.contains(gpu::BarrierSync::INDEX_INPUT) {
        stages |= vk::PipelineStageFlags2::INDEX_INPUT;
    }
    if sync.contains(gpu::BarrierSync::VERTEX_SHADER) {
        stages |= vk::PipelineStageFlags2::VERTEX_SHADER;
    }
    if sync.contains(gpu::BarrierSync::HOST) {
        stages |= vk::PipelineStageFlags2::HOST;
    }
    if sync.contains(gpu::BarrierSync::ACCELERATION_STRUCTURE_BUILD) {
        stages |= vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR;
    }
    if sync.contains(gpu::BarrierSync::RAY_TRACING_SHADER) {
        stages |= vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR;
    }
    if sync.contains(gpu::BarrierSync::MESH_SHADER) {
        stages |= vk::PipelineStageFlags2::MESH_SHADER_EXT;
    }
    if sync.contains(gpu::BarrierSync::TASK_SHADER) {
        stages |= vk::PipelineStageFlags2::TASK_SHADER_EXT;
    }
    stages
}

fn barrier_access_to_access(access: gpu::BarrierAccess) -> vk::AccessFlags2 {
    let mut vk_access = vk::AccessFlags2::empty();
    if access.contains(gpu::BarrierAccess::INDEX_READ) {
        vk_access |= vk::AccessFlags2::INDEX_READ;
    }
    if access.contains(gpu::BarrierAccess::INDIRECT_READ) {
        vk_access |= vk::AccessFlags2::INDIRECT_COMMAND_READ;
    }
    if access.contains(gpu::BarrierAccess::VERTEX_INPUT_READ) {
        vk_access |= vk::AccessFlags2::VERTEX_ATTRIBUTE_READ;
    }
    if access.contains(gpu::BarrierAccess::CONSTANT_READ) {
        vk_access |= vk::AccessFlags2::UNIFORM_READ;
    }
    if access.intersects(gpu::BarrierAccess::SAMPLING_READ) {
        vk_access |= vk::AccessFlags2::SHADER_SAMPLED_READ;
    }
    if access.intersects(gpu::BarrierAccess::STORAGE_READ) {
        vk_access |= vk::AccessFlags2::SHADER_STORAGE_READ;
    }
    if access.contains(gpu::BarrierAccess::STORAGE_WRITE) {
        vk_access |= vk::AccessFlags2::SHADER_STORAGE_WRITE;
    }
    if access.contains(gpu::BarrierAccess::COPY_READ) {
        vk_access |= vk::AccessFlags2::TRANSFER_READ;
    }
    if access.contains(gpu::BarrierAccess::COPY_WRITE) {
        vk_access |= vk::AccessFlags2::TRANSFER_WRITE;
    }
    if access.contains(gpu::BarrierAccess::CLEAR_WRITE) {
        vk_access |= vk::AccessFlags2::TRANSFER_WRITE;
    }
    if access.contains(gpu::BarrierAccess::BLIT_WRITE) {
        vk_access |= vk::AccessFlags2::TRANSFER_WRITE;
    }
    if access.contains(gpu::BarrierAccess::BLIT_READ) {
        vk_access |= vk::AccessFlags2::TRANSFER_READ;
    }
    if access.contains(gpu::BarrierAccess::RESOLVE_READ) {
        vk_access |= vk::AccessFlags2::TRANSFER_READ;
    }
    if access.contains(gpu::BarrierAccess::RESOLVE_WRITE) {
        vk_access |= vk::AccessFlags2::TRANSFER_WRITE;
    }
    if access.contains(gpu::BarrierAccess::DEPTH_STENCIL_READ) {
        vk_access |= vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ;
    }
    if access.contains(gpu::BarrierAccess::DEPTH_STENCIL_WRITE) {
        vk_access |= vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE;
    }
    if access.contains(gpu::BarrierAccess::RENDER_TARGET_READ) {
        vk_access |= vk::AccessFlags2::COLOR_ATTACHMENT_READ;
    }
    if access.contains(gpu::BarrierAccess::RENDER_TARGET_WRITE) {
        vk_access |= vk::AccessFlags2::COLOR_ATTACHMENT_WRITE;
    }
    if access.contains(gpu::BarrierAccess::SHADER_READ) {
        vk_access |= vk::AccessFlags2::SHADER_READ;
    }
    if access.contains(gpu::BarrierAccess::SHADER_WRITE) {
        vk_access |= vk::AccessFlags2::SHADER_WRITE;
    }
    if access.contains(gpu::BarrierAccess::MEMORY_READ) {
        vk_access |= vk::AccessFlags2::MEMORY_READ;
    }
    if access.contains(gpu::BarrierAccess::MEMORY_WRITE) {
        vk_access |= vk::AccessFlags2::MEMORY_WRITE;
    }
    if access.contains(gpu::BarrierAccess::HOST_READ) {
        vk_access |= vk::AccessFlags2::HOST_READ;
    }
    if access.contains(gpu::BarrierAccess::HOST_WRITE) {
        vk_access |= vk::AccessFlags2::HOST_WRITE;
    }
    if access.contains(gpu::BarrierAccess::ACCELERATION_STRUCTURE_READ) {
        vk_access |= vk::AccessFlags2::ACCELERATION_STRUCTURE_READ_KHR;
    }
    if access.contains(gpu::BarrierAccess::ACCELERATION_STRUCTURE_WRITE) {
        vk_access |= vk::AccessFlags2::ACCELERATION_STRUCTURE_WRITE_KHR;
    }
    vk_access
}

pub(crate) fn texture_layout_to_image_layout(layout: gpu::TextureLayout) -> vk::ImageLayout {
    match layout {
        gpu::TextureLayout::CopyDst => vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        gpu::TextureLayout::CopySrc => vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        gpu::TextureLayout::DepthStencilRead => vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
        gpu::TextureLayout::DepthStencilReadWrite => {
            vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
        }
        gpu::TextureLayout::General => vk::ImageLayout::GENERAL,
        gpu::TextureLayout::Sampled => vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        gpu::TextureLayout::Storage => vk::ImageLayout::GENERAL,
        gpu::TextureLayout::RenderTarget => vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        gpu::TextureLayout::ResolveSrc => vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        gpu::TextureLayout::ResolveDst => vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        gpu::TextureLayout::Undefined => vk::ImageLayout::UNDEFINED,
        gpu::TextureLayout::Present => vk::ImageLayout::PRESENT_SRC_KHR,
        gpu::TextureLayout::GeneralReadOnly => vk::ImageLayout::READ_ONLY_OPTIMAL,
    }
}

pub(crate) fn aspect_mask_from_format(format: gpu::Format) -> vk::ImageAspectFlags {
    let mut aspects = vk::ImageAspectFlags::empty();
    if format.is_stencil() {
        aspects |= vk::ImageAspectFlags::STENCIL;
    }
    if format.is_depth() {
        aspects |= vk::ImageAspectFlags::DEPTH;
    }
    if aspects.is_empty() {
        aspects = vk::ImageAspectFlags::COLOR;
    }
    aspects
}

pub(crate) fn aspect_mask_from_format_with_plane(
    format: gpu::Format,
    plane: TexturePlane,
) -> vk::ImageAspectFlags {
    let mut aspects = aspect_mask_from_format(format);
    if aspects.as_raw().count_ones() > 1 {
        assert!(format.is_depth() && format.is_stencil());
        if format.is_stencil() && plane == TexturePlane::Secondary {
            aspects = vk::ImageAspectFlags::STENCIL;
        } else {
            aspects = vk::ImageAspectFlags::DEPTH;
        }
    }
    aspects
}

pub(crate) fn index_format_to_vk(format: gpu::IndexFormat) -> vk::IndexType {
    match format {
        gpu::IndexFormat::U16 => vk::IndexType::UINT16,
        gpu::IndexFormat::U32 => vk::IndexType::UINT32,
    }
}
