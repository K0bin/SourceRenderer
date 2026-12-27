use super::gpu::{self, Buffer as _, CommandBuffer as _, CommandPool as _};
use super::{AccelerationStructure, BottomLevelAccelerationStructureInfo, *};
use atomic_refcell::AtomicRefMut;
use bytemuck::Pod;
use smallvec::SmallVec;
use sourcerenderer_core::gpu::RenderPassResumeSuspend;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use sourcerenderer_core::Vec3UI;

const DEBUG_FORCE_FAT_BARRIER: bool = false;

pub enum Barrier<'a> {
    RawTextureBarrier {
        old_sync: BarrierSync,
        new_sync: BarrierSync,
        old_layout: TextureLayout,
        new_layout: TextureLayout,
        old_access: BarrierAccess,
        new_access: BarrierAccess,
        texture: &'a active_gpu_backend::Texture,
        range: BarrierTextureRange,
        queue_ownership: Option<QueueOwnershipTransfer>,
    },
    TextureBarrier {
        old_sync: BarrierSync,
        new_sync: BarrierSync,
        old_layout: TextureLayout,
        new_layout: TextureLayout,
        old_access: BarrierAccess,
        new_access: BarrierAccess,
        texture: &'a super::Texture,
        range: BarrierTextureRange,
        queue_ownership: Option<QueueOwnershipTransfer>,
    },
    BufferBarrier {
        old_sync: BarrierSync,
        new_sync: BarrierSync,
        old_access: BarrierAccess,
        new_access: BarrierAccess,
        buffer: BufferRef<'a>,
        queue_ownership: Option<QueueOwnershipTransfer>,
    },
    GlobalBarrier {
        old_sync: BarrierSync,
        new_sync: BarrierSync,
        old_access: BarrierAccess,
        new_access: BarrierAccess,
    },
}

pub struct BarrierBatch<'barrier_batch, 'cmd_buffer : 'barrier_batch> {
    cmd_buffer: &'barrier_batch mut CommandBuffer<'cmd_buffer>,
    pending_barriers: SmallVec<[Barrier<'barrier_batch>; 4]>,
}

impl<'a, 'b : 'a> BarrierBatch<'a, 'b> {
    pub fn barrier(&mut self, barrier: Barrier<'a>) {
        self.pending_barriers.push(barrier);
    }
}

impl<'a, 'b : 'a> Drop for BarrierBatch<'a, 'b> {
    fn drop(&mut self) {
        self.cmd_buffer.barrier(&self.pending_barriers);
    }
}

#[derive(Clone)]
pub enum PipelineBinding<'a> {
    Graphics(&'a super::GraphicsPipeline),
    MeshGraphics(&'a super::MeshGraphicsPipeline),
    Compute(&'a super::ComputePipeline),
    RayTracing(&'a super::RayTracingPipeline),
}
impl<'a> From<&'a super::GraphicsPipeline> for PipelineBinding<'a> {
    fn from(pipeline: &'a GraphicsPipeline) -> Self {
        PipelineBinding::Graphics(pipeline)
    }
}
impl<'a> From<&'a super::MeshGraphicsPipeline> for PipelineBinding<'a> {
    fn from(pipeline: &'a MeshGraphicsPipeline) -> Self {
        PipelineBinding::MeshGraphics(pipeline)
    }
}
impl<'a> From<&'a super::RayTracingPipeline> for PipelineBinding<'a> {
    fn from(pipeline: &'a RayTracingPipeline) -> Self {
        PipelineBinding::RayTracing(pipeline)
    }
}
impl<'a> From<&'a super::ComputePipeline> for PipelineBinding<'a> {
    fn from(pipeline: &'a ComputePipeline) -> Self {
        PipelineBinding::Compute(pipeline)
    }
}

pub struct CommandBuffer<'a> {
    command_pool: AtomicRefMut<'a, CommandPool>,
    cmd_buffer_handle: ManuallyDrop<active_gpu_backend::CommandBuffer>,
    destroyer: Arc<DeferredDestroyer>,
    active_query_range: Option<QueryRange>,
    queue_type: QueueType,
    finished: bool,
    no_send_sync: PhantomData<*mut u8>,
    cares_about_texture_layout: bool,
}

pub enum BufferRef<'a> {
    Transient(&'a TransientBufferSlice),
    Regular(&'a Arc<BufferSlice>),
}

impl<'a> BufferRef<'a> {
    #[inline(always)]
    fn deconstruct(&self, frame: u64) -> BufferHandleRef<'a> {
        match self {
            BufferRef::Regular(b) => BufferHandleRef {
                handle: b.handle(),
                offset: b.offset(),
                length: b.length(),
            },
            BufferRef::Transient(t) => BufferHandleRef {
                handle: t.handle(frame),
                offset: t.offset(),
                length: t.length(),
            },
        }
    }
}

impl<'a> Clone for BufferRef<'a> {
    fn clone(&self) -> Self {
        match self {
            BufferRef::Regular(b) => BufferRef::Regular(b),
            BufferRef::Transient(t) => BufferRef::Transient(t),
        }
    }
}

struct BufferHandleRef<'a> {
    handle: &'a active_gpu_backend::Buffer,
    offset: u64,
    length: u64,
}

pub struct BufferArrayEntry<'a> {
    pub buffer: BufferRef<'a>,
    pub offset: u64,
    pub length: u64,
}

impl<'a> Copy for BufferRef<'a> {}

impl<'a> CommandBuffer<'a> {
    pub(super) fn new(
        mut command_pool: AtomicRefMut<'a, CommandPool>,
        destroyer: &Arc<DeferredDestroyer>,
        queue_type: QueueType,
        name: Option<&str>,
        cares_about_texture_layout: bool,
    ) -> Self {
        let handle = unsafe { command_pool.command_pool().create_command_buffer(name) };
        Self {
            command_pool,
            cmd_buffer_handle: ManuallyDrop::new(handle),
            destroyer: destroyer.clone(),
            active_query_range: None,
            queue_type,
            finished: false,
            no_send_sync: PhantomData,
            cares_about_texture_layout,
        }
    }

    pub fn set_vertex_buffer(&mut self, index: u32, buffer: BufferRef, offset: u64) {
        let BufferHandleRef {
            handle: buffer_handle,
            offset: buffer_offset,
            length: _,
        } = buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle
                .set_vertex_buffer(index, buffer_handle, buffer_offset + offset);
        }
    }

    pub fn set_index_buffer(&mut self, buffer: BufferRef, offset: u64, format: IndexFormat) {
        let BufferHandleRef {
            handle: buffer_handle,
            offset: buffer_offset,
            length: _,
        } = buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle
                .set_index_buffer(buffer_handle, buffer_offset + offset, format);
        }
    }

    pub fn set_pipeline(&mut self, pipeline: PipelineBinding) {
        unsafe {
            let gpu_pipeline_binding = match pipeline {
                PipelineBinding::Graphics(p) => gpu::PipelineBinding::Graphics(p.handle()),
                PipelineBinding::Compute(p) => gpu::PipelineBinding::Compute(p.handle()),
                PipelineBinding::RayTracing(p) => gpu::PipelineBinding::RayTracing(p.handle()),
                PipelineBinding::MeshGraphics(p) => gpu::PipelineBinding::MeshGraphics(p.handle()),
            };
            self.cmd_buffer_handle.set_pipeline(gpu_pipeline_binding);
        }
    }

    pub fn set_viewports(&mut self, viewports: &[Viewport]) {
        unsafe {
            self.cmd_buffer_handle.set_viewports(viewports);
        }
    }

    pub fn set_scissors(&mut self, scissors: &[Scissor]) {
        unsafe {
            self.cmd_buffer_handle.set_scissors(scissors);
        }
    }

    pub fn set_push_constant_data<T: Pod>(
        &mut self,
        data: &[T],
    ) {
        unsafe {
            self.cmd_buffer_handle
                .set_push_constant_data(data.as_ptr() as *const c_void, std::mem::size_of_val(data) as u64);
        }
    }

    pub fn draw(
        &mut self,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) {
        unsafe {
            self.cmd_buffer_handle
                .draw(vertex_count, instance_count, first_vertex, first_instance);
        }
    }

    pub fn draw_indexed(
        &mut self,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        vertex_offset: i32,
        first_instance: u32,
    ) {
        unsafe {
            self.cmd_buffer_handle.draw_indexed(
                index_count,
                instance_count,
                first_index,
                vertex_offset,
                first_instance,
            );
        }
    }

    pub fn draw_indexed_indirect(
        &mut self,
        draw_buffer: BufferRef,
        draw_buffer_offset: u64,
        draw_count: u32,
        stride: u32,
    ) {
        let BufferHandleRef {
            handle: draw_buffer_handle,
            offset: draw_buffer_buffer_offset,
            length: _,
        } = draw_buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.draw_indexed_indirect(
                draw_buffer_handle,
                draw_buffer_buffer_offset + draw_buffer_offset,
                draw_count,
                stride,
            );
        }
    }

    pub fn draw_indirect(
        &mut self,
        draw_buffer: BufferRef,
        draw_buffer_offset: u64,
        draw_count: u32,
        stride: u32,
    ) {
        let BufferHandleRef {
            handle: draw_buffer_handle,
            offset: draw_buffer_buffer_offset,
            length: _,
        } = draw_buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.draw_indirect(
                draw_buffer_handle,
                draw_buffer_buffer_offset + draw_buffer_offset,
                draw_count,
                stride,
            );
        }
    }

    pub fn draw_indexed_indirect_count(
        &mut self,
        draw_buffer: BufferRef,
        draw_buffer_offset: u64,
        count_buffer: BufferRef,
        count_buffer_offset: u64,
        max_draw_count: u32,
        stride: u32,
    ) {
        let BufferHandleRef {
            handle: draw_buffer_handle,
            offset: draw_buffer_buffer_offset,
            length: _,
        } = draw_buffer.deconstruct(self.generation());
        let BufferHandleRef {
            handle: count_buffer_handle,
            offset: count_buffer_buffer_offset,
            length: _,
        } = count_buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.draw_indexed_indirect_count(
                draw_buffer_handle,
                draw_buffer_buffer_offset + draw_buffer_offset,
                count_buffer_handle,
                count_buffer_buffer_offset + count_buffer_offset,
                max_draw_count,
                stride,
            );
        }
    }

    pub fn draw_indirect_count(
        &mut self,
        draw_buffer: BufferRef,
        draw_buffer_offset: u64,
        count_buffer: BufferRef,
        count_buffer_offset: u64,
        max_draw_count: u32,
        stride: u32,
    ) {
        let BufferHandleRef {
            handle: draw_buffer_handle,
            offset: draw_buffer_buffer_offset,
            length: _,
        } = draw_buffer.deconstruct(self.generation());
        let BufferHandleRef {
            handle: count_buffer_handle,
            offset: count_buffer_buffer_offset,
            length: _,
        } = count_buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.draw_indirect_count(
                draw_buffer_handle,
                draw_buffer_buffer_offset + draw_buffer_offset,
                count_buffer_handle,
                count_buffer_buffer_offset + count_buffer_offset,
                max_draw_count,
                stride,
            );
        }
    }

    pub fn draw_mesh_tasks(&mut self, group_count_x: u32, group_count_y: u32, group_count_z: u32) {
        unsafe {
            self.cmd_buffer_handle
                .draw_mesh_tasks(group_count_x, group_count_y, group_count_z);
        }
    }

    pub fn draw_mesh_tasks_indirect(
        &mut self,
        draw_buffer: BufferRef,
        draw_buffer_offset: u64,
        draw_count: u32,
        stride: u32,
    ) {
        let BufferHandleRef {
            handle: draw_buffer_handle,
            offset: draw_buffer_buffer_offset,
            length: _,
        } = draw_buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.draw_mesh_tasks_indirect(
                draw_buffer_handle,
                draw_buffer_buffer_offset + draw_buffer_offset,
                draw_count,
                stride,
            );
        }
    }

    pub fn draw_mesh_tasks_indirect_count(
        &mut self,
        draw_buffer: BufferRef,
        draw_buffer_offset: u64,
        count_buffer: BufferRef,
        count_buffer_offset: u64,
        max_draw_count: u32,
        stride: u32,
    ) {
        let BufferHandleRef {
            handle: draw_buffer_handle,
            offset: draw_buffer_buffer_offset,
            length: _,
        } = draw_buffer.deconstruct(self.generation());
        let BufferHandleRef {
            handle: count_buffer_handle,
            offset: count_buffer_buffer_offset,
            length: _,
        } = count_buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.draw_mesh_tasks_indirect_count(
                draw_buffer_handle,
                draw_buffer_buffer_offset + draw_buffer_offset,
                count_buffer_handle,
                count_buffer_buffer_offset + count_buffer_offset,
                max_draw_count,
                stride,
            );
        }
    }

    pub fn bind_sampling_view(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        texture: &super::TextureView,
        mut texture_layout: TextureLayout,
    ) {
        debug_assert!(texture_layout == TextureLayout::General
            || texture_layout == TextureLayout::GeneralReadOnly
            || texture_layout == TextureLayout::Sampled);

        if !self.cares_about_texture_layout {
            texture_layout = TextureLayout::General;
        }

        unsafe {
            self.cmd_buffer_handle
                .bind_sampling_view(frequency, binding, texture.handle(), texture_layout);
        }
    }

    pub fn bind_storage_view_array(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        textures: &[&super::TextureView],
        mut texture_layout: TextureLayout,
    ) {
        debug_assert!(texture_layout == TextureLayout::General
            || texture_layout == TextureLayout::GeneralReadOnly
            || texture_layout == TextureLayout::Storage);

        let handles: SmallVec<[&active_gpu_backend::TextureView; 4]> =
            textures.iter().map(|texture| texture.handle()).collect();

        if !self.cares_about_texture_layout {
            texture_layout = TextureLayout::General;
        }

        unsafe {
            self.cmd_buffer_handle
                .bind_storage_view_array(frequency, binding, &handles, texture_layout);
        }
    }

    pub fn bind_uniform_buffer(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        buffer: BufferRef,
        offset: u64,
        length: u64,
    ) {
        let BufferHandleRef {
            handle: buffer_handle,
            offset: buffer_offset,
            length: buffer_length,
        } = buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.bind_uniform_buffer(
                frequency,
                binding,
                buffer_handle,
                buffer_offset + offset,
                length.min(buffer_length - offset),
            );
        }
    }

    pub fn bind_uniform_buffer_array(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        buffers: &[BufferArrayEntry],
    ) {
        let buffers: SmallVec<[gpu::BufferArrayEntry<ActiveBackend>; 4]> = buffers
            .iter()
            .map(|b| {
                let BufferHandleRef {
                    handle: buffer_handle,
                    offset: buffer_offset,
                    length: buffer_length,
                } = b.buffer.deconstruct(self.generation());

                gpu::BufferArrayEntry {
                    buffer: buffer_handle,
                    offset: buffer_offset + b.offset,
                    length: b.length.min(buffer_length - b.offset),
                }
            })
            .collect();

        unsafe {
            self.cmd_buffer_handle
                .bind_uniform_buffer_array(frequency, binding, &buffers);
        }
    }

    pub fn bind_storage_buffer(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        buffer: BufferRef,
        offset: u64,
        length: u64,
    ) {
        let BufferHandleRef {
            handle: buffer_handle,
            offset: buffer_offset,
            length: buffer_length,
        } = buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.bind_storage_buffer(
                frequency,
                binding,
                buffer_handle,
                buffer_offset + offset,
                length.min(buffer_length - offset),
            );
        }
    }

    pub fn bind_storage_buffer_array(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        buffers: &[BufferArrayEntry],
    ) {
        let buffers: SmallVec<[gpu::BufferArrayEntry<ActiveBackend>; 4]> = buffers
            .iter()
            .map(|b| {
                let BufferHandleRef {
                    handle: buffer_handle,
                    offset: buffer_offset,
                    length: buffer_length,
                } = b.buffer.deconstruct(self.generation());

                gpu::BufferArrayEntry {
                    buffer: buffer_handle,
                    offset: buffer_offset + b.offset,
                    length: b.length.min(buffer_length - b.offset),
                }
            })
            .collect();

        unsafe {
            self.cmd_buffer_handle
                .bind_storage_buffer_array(frequency, binding, &buffers);
        }
    }

    pub fn bind_storage_view(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        texture: &super::TextureView,
        mut texture_layout: TextureLayout
    ) {
        debug_assert!(texture_layout == TextureLayout::General
            || texture_layout == TextureLayout::GeneralReadOnly
            || texture_layout == TextureLayout::Storage);

        if !self.cares_about_texture_layout {
            texture_layout = TextureLayout::General;
        }

        unsafe {
            self.cmd_buffer_handle
                .bind_storage_view(frequency, binding, texture.handle(), texture_layout);
        }
    }

    pub fn bind_sampler(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        sampler: &super::Sampler,
    ) {
        unsafe {
            self.cmd_buffer_handle
                .bind_sampler(frequency, binding, sampler.handle());
        }
    }

    pub fn bind_acceleration_structure(
        &mut self,
        frequency: BindingFrequency,
        binding: u32,
        acceleration_structure: &AccelerationStructure,
    ) {
        unsafe {
            self.cmd_buffer_handle.bind_acceleration_structure(
                frequency,
                binding,
                acceleration_structure.handle(),
            );
        }
    }

    pub fn clear_binding(&mut self, frequency: BindingFrequency, binding: u32) {
        unsafe {
            self.cmd_buffer_handle.clear_binding(frequency, binding);
        }
    }

    pub fn clear_all_bindings(&mut self, frequency: BindingFrequency) {
        unsafe {
            self.cmd_buffer_handle.clear_all_bindings(frequency);
        }
    }

    pub fn finish_binding(&mut self) {
        unsafe {
            self.cmd_buffer_handle
                .finish_binding(&mut self.command_pool.command_pool());
        }
    }

    pub fn begin_label(&mut self, label: &str) {
        unsafe {
            self.cmd_buffer_handle.begin_label(label);
        }
    }

    pub fn end_label(&mut self) {
        unsafe {
            self.cmd_buffer_handle.end_label();
        }
    }

    pub fn dispatch(&mut self, group_count_x: u32, group_count_y: u32, group_count_z: u32) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }

        unsafe {
            self.cmd_buffer_handle
                .dispatch(group_count_x, group_count_y, group_count_z);
        }

        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn dispatch_indirect(&mut self, buffer: BufferRef, offset: u64) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }

        let BufferHandleRef {
            handle: buffer_handle,
            offset: buffer_offset,
            length: _,
        } = buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle
                .dispatch_indirect(buffer_handle, buffer_offset + offset);
        }

        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn set_stencil_reference(&mut self, reference: u32) {
        unsafe {
            self.cmd_buffer_handle.set_stencil_reference(reference);
        }
    }

    pub fn blit(
        &mut self,
        src_texture: &super::Texture,
        src_subresource: TextureSubresource,
        src_layout: TextureLayout,
        dst_texture: &super::Texture,
        dst_subresource: TextureSubresource,
        dst_layout: TextureLayout,
    ) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
        unsafe {
            self.cmd_buffer_handle.blit(
                src_texture.handle(),
                src_subresource,
                src_layout,
                dst_texture.handle(),
                dst_subresource,
                dst_layout,
            );
        }
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn blit_to_handle(
        &mut self,
        src_texture: &super::Texture,
        src_subresource: TextureSubresource,
        src_layout: TextureLayout,
        dst_texture_handle: &active_gpu_backend::Texture,
        dst_subresource: TextureSubresource,
        dst_layout: TextureLayout,
    ) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
        unsafe {
            self.cmd_buffer_handle.blit(
                src_texture.handle(),
                src_subresource,
                src_layout,
                dst_texture_handle,
                dst_subresource,
                dst_layout,
            );
        }
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn copy_buffer_to_texture(
        &mut self,
        src_buffer: BufferRef,
        texture: &Texture,
        mut dst_layout: TextureLayout,
        region: &BufferTextureCopyRegion,
    ) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
        let BufferHandleRef {
            handle: buffer_handle,
            offset: buffer_offset,
            length: _,
        } = src_buffer.deconstruct(self.generation());

        if !self.cares_about_texture_layout {
            dst_layout = TextureLayout::General;
        }

        unsafe {
            self.cmd_buffer_handle.copy_buffer_to_texture(
                buffer_handle,
                texture.handle(),
                dst_layout,
                &BufferTextureCopyRegion {
                    buffer_offset: region.buffer_offset + buffer_offset,
                    ..region.clone()
                },
            );
        }
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn copy_texture(
        &mut self,
        src: &Texture,
        src_subresource: TextureSubresource,
        mut src_layout: TextureLayout,
        src_offset: Vec3UI,
        dst: &Texture,
        dst_subresource: TextureSubresource,
        mut dst_layout: TextureLayout,
        dst_offset: Vec3UI,
        extent: Vec3UI,
    ) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }

        if !self.cares_about_texture_layout {
            src_layout = TextureLayout::General;
            dst_layout = TextureLayout::General;
        }

        unsafe {
            self.cmd_buffer_handle.copy_texture(
                src.handle(),
                src_subresource,
                src_layout,
                src_offset,
                dst.handle(),
                dst_subresource,
                dst_layout,
                dst_offset,
                extent,
            );
        }
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn begin(&mut self) {
        unsafe { self.cmd_buffer_handle.begin() }
    }

    pub fn finish(mut self) -> FinishedCommandBuffer {
        self.finished = true;

        let cmd_buffer = unsafe {
            self.cmd_buffer_handle.finish();
            ManuallyDrop::take(&mut self.cmd_buffer_handle)
        };

        FinishedCommandBuffer::new(cmd_buffer)
    }

    pub fn copy_clear_texture(
        &mut self,
        view: &super::Texture,
        texture_subresource: TextureSubresource,
        mut texture_layout: TextureLayout,
        values: [u32; 4],
    ) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
        if !self.cares_about_texture_layout {
            texture_layout = TextureLayout::General;
        }
        unsafe {
            self.cmd_buffer_handle.copy_clear_texture(
                view.handle(),
                texture_subresource,
                texture_layout,
                values,
            );
        }
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn copy_clear_buffer(
        &mut self,
        buffer: BufferRef,
        offset: u64,
        length_in_u32s: u64,
        value: u32,
    ) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
        let BufferHandleRef {
            handle: buffer_handle,
            offset: buffer_offset,
            length: buffer_length,
        } = buffer.deconstruct(self.generation());
        unsafe {
            self.cmd_buffer_handle.copy_clear_buffer(
                buffer_handle,
                offset + buffer_offset,
                length_in_u32s.min((buffer_length - offset) / 4),
                value,
            );
        }
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn upload_dynamic_data<T: Pod>(
        &mut self,
        device: &Device,
        data: &[T],
        usage: BufferUsage,
    ) -> Result<TransientBufferSlice, OutOfMemoryError> {
        let required_size = std::mem::size_of_val(data);
        let size = align_up(required_size.max(64), 64);

        let buffer = self.command_pool.transient_buffer_allocator().get_slice(
            &BufferInfo {
                size: size as u64,
                usage,
                sharing_mode: QueueSharingMode::Exclusive,
            },
            MemoryUsage::MappableGPUMemory,
            self.generation(),
            None,
        )?;

        buffer.write(&device.handle(), self.generation(), data);
        Ok(buffer)
    }

    pub fn create_temporary_buffer(
        &mut self,
        info: &BufferInfo,
        usage: MemoryUsage,
    ) -> Result<TransientBufferSlice, OutOfMemoryError> {
        self.command_pool.transient_buffer_allocator().get_slice(
            info,
            usage,
            self.generation(),
            None,
        )
    }

    fn fat_barrier(&mut self) {
        let fat_core_barrier = [gpu::Barrier::GlobalBarrier {
            old_sync: gpu::BarrierSync::all() & Queue::all_barrier_syncs(self.queue_type),
            new_sync: gpu::BarrierSync::all() & Queue::all_barrier_syncs(self.queue_type),
            old_access: gpu::BarrierAccess::MEMORY_WRITE,
            new_access: gpu::BarrierAccess::MEMORY_READ | gpu::BarrierAccess::MEMORY_WRITE,
        }];

        unsafe {
            self.cmd_buffer_handle.barrier(&fat_core_barrier);
        }
    }

    pub fn barrier_batch(&mut self) -> BarrierBatch<'_, 'a> {
        BarrierBatch::<'_, 'a> {
            cmd_buffer: self,
            pending_barriers: SmallVec::new(),
        }
    }

    pub fn barrier(&mut self, barriers: &[Barrier]) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }

        let core_barriers: SmallVec<[active_gpu_backend::Barrier; 4]> = barriers
            .iter()
            .map(|b| match b {
                Barrier::TextureBarrier {
                    old_sync,
                    new_sync,
                    old_layout,
                    new_layout,
                    old_access,
                    new_access,
                    texture,
                    range,
                    queue_ownership,
                } => gpu::Barrier::TextureBarrier {
                    old_sync: *old_sync & Queue::all_barrier_syncs(self.queue_type),
                    new_sync: *new_sync & Queue::all_barrier_syncs(self.queue_type),
                    old_layout: if self.cares_about_texture_layout || *old_layout == TextureLayout::Undefined { *old_layout } else { TextureLayout::General },
                    new_layout: if self.cares_about_texture_layout || *new_layout == TextureLayout::Present { *new_layout } else { TextureLayout::General },
                    old_access: *old_access,
                    new_access: *new_access,
                    texture: texture.handle(),
                    range: range.clone(),
                    queue_ownership: queue_ownership.clone(),
                },
                Barrier::BufferBarrier {
                    old_sync,
                    new_sync,
                    old_access,
                    new_access,
                    buffer,
                    queue_ownership,
                } => {
                    let BufferHandleRef {
                        handle: buffer_handle,
                        offset: buffer_offset,
                        length: buffer_length,
                    } = buffer.deconstruct(self.generation());
                    gpu::Barrier::BufferBarrier {
                        old_sync: *old_sync & Queue::all_barrier_syncs(self.queue_type),
                        new_sync: *new_sync & Queue::all_barrier_syncs(self.queue_type),
                        old_access: *old_access,
                        new_access: *new_access,
                        buffer: buffer_handle,
                        offset: buffer_offset,
                        length: buffer_length,
                        queue_ownership: queue_ownership.clone(),
                    }
                }
                Barrier::GlobalBarrier {
                    old_sync,
                    new_sync,
                    old_access,
                    new_access,
                } => gpu::Barrier::GlobalBarrier {
                    old_sync: *old_sync & Queue::all_barrier_syncs(self.queue_type),
                    new_sync: *new_sync & Queue::all_barrier_syncs(self.queue_type),
                    old_access: *old_access,
                    new_access: *new_access,
                },
                Barrier::RawTextureBarrier {
                    old_sync,
                    new_sync,
                    old_layout,
                    new_layout,
                    old_access,
                    new_access,
                    texture,
                    range,
                    queue_ownership,
                } => gpu::Barrier::TextureBarrier {
                    old_sync: *old_sync & Queue::all_barrier_syncs(self.queue_type),
                    new_sync: *new_sync & Queue::all_barrier_syncs(self.queue_type),
                    old_layout: if self.cares_about_texture_layout || *old_layout == TextureLayout::Undefined { *old_layout } else { TextureLayout::General },
                    new_layout: if self.cares_about_texture_layout || *new_layout == TextureLayout::Present { *new_layout } else { TextureLayout::General },
                    old_access: *old_access,
                    new_access: *new_access,
                    texture: *texture,
                    range: range.clone(),
                    queue_ownership: queue_ownership.clone(),
                },
            })
            .collect();

        unsafe {
            self.cmd_buffer_handle.barrier(&core_barriers);
        }
    }

    pub fn begin_render_pass(&mut self, renderpass_info: &RenderPassBeginInfo) {
        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }

        let attachments: SmallVec<[active_gpu_backend::RenderTarget; 5]> = renderpass_info
            .render_targets
            .iter()
            .map(|a| {
                debug_assert!(a.texture_layout == TextureLayout::RenderTarget
                    || a.texture_layout == TextureLayout::General);

                gpu::RenderTarget {
                    view: a.view.handle(),
                    load_op: a.load_op,
                    store_op: match &a.store_op {
                        StoreOp::Store => gpu::StoreOp::Store,
                        StoreOp::DontCare => gpu::StoreOp::DontCare,
                        StoreOp::Resolve(resolve_attachment) => {
                            debug_assert!(resolve_attachment.texture_layout == TextureLayout::RenderTarget
                                || resolve_attachment.texture_layout == TextureLayout::General
                                || resolve_attachment.texture_layout == TextureLayout::ResolveDst);

                            gpu::StoreOp::Resolve(gpu::ResolveAttachment {
                                view: resolve_attachment.view.handle(),
                                mode: resolve_attachment.mode,
                                texture_layout: if self.cares_about_texture_layout { resolve_attachment.texture_layout } else { TextureLayout::General },
                            })
                        }
                    },
                    texture_layout: if self.cares_about_texture_layout { a.texture_layout } else { TextureLayout::General },
                }
            })
            .collect();

        let depth_stencil =
            renderpass_info
                .depth_stencil
                .as_ref()
                .map(|a| {
                    debug_assert!(a.texture_layout == TextureLayout::DepthStencilRead
                        || a.texture_layout == TextureLayout::DepthStencilReadWrite
                        || a.texture_layout == TextureLayout::General
                        || a.texture_layout == TextureLayout::GeneralReadOnly);

                    gpu::DepthStencilAttachment {
                        view: a.view.handle(),
                        load_op: a.load_op,
                        store_op: match &a.store_op {
                            StoreOp::Store => gpu::StoreOp::Store,
                            StoreOp::DontCare => gpu::StoreOp::DontCare,
                            StoreOp::Resolve(resolve_attachment) => {
                                gpu::StoreOp::Resolve(gpu::ResolveAttachment {
                                    view: resolve_attachment.view.handle(),
                                    mode: resolve_attachment.mode,
                                    texture_layout: if self.cares_about_texture_layout { resolve_attachment.texture_layout } else { TextureLayout::General }
                                })
                            }
                        },
                        texture_layout: if self.cares_about_texture_layout { a.texture_layout } else { TextureLayout::General },
                    }
                });

        self.active_query_range = renderpass_info.query_range.clone();
        let frame = self.generation();
        unsafe {
            self.cmd_buffer_handle
                .begin_render_pass(&gpu::RenderPassBeginInfo {
                    render_targets: &attachments,
                    depth_stencil: depth_stencil.as_ref(),
                    resume_suspend: renderpass_info.resume_suspend,
                    query_pool: renderpass_info
                        .query_range
                        .as_ref()
                        .map(|q| q.pool_handle(frame)),
                });
        }
    }

    pub fn end_render_pass(&mut self) {
        unsafe {
            self.cmd_buffer_handle.end_render_pass();
        }

        if DEBUG_FORCE_FAT_BARRIER {
            self.fat_barrier();
        }
    }

    pub fn preallocate_acceleration_structure_scratch_memory(&mut self, scratch_size: u64) {
        let scratch_result = self.command_pool.transient_buffer_allocator().get_slice(
            &BufferInfo {
                size: scratch_size,
                usage: BufferUsage::ACCELERATION_STRUCTURE_BUILD | BufferUsage::STORAGE,
                sharing_mode: QueueSharingMode::Exclusive,
            },
            MemoryUsage::GPUMemory,
            self.generation(),
            None,
        );

        if let Ok(scratch) = scratch_result {
            self.command_pool.acceleration_structure_scratch = Some(scratch);
            self.command_pool.acceleration_structure_scratch_offset = 0;
        }
    }

    pub fn create_bottom_level_acceleration_structure(
        &mut self,
        info: &BottomLevelAccelerationStructureInfo,
        mut use_preallocated_scratch: bool,
    ) -> Option<AccelerationStructure> {
        assert_ne!(info.mesh_parts.len(), 0);
        let frame = self.generation();
        let core_info = gpu::BottomLevelAccelerationStructureInfo {
            index_format: info.index_format,
            vertex_position_offset: info.vertex_position_offset,
            vertex_buffer: info.vertex_buffer.handle(),
            vertex_buffer_offset: info.vertex_buffer.offset() + info.vertex_buffer_offset as u64,
            vertex_stride: info.vertex_stride,
            vertex_format: info.vertex_format,
            index_buffer: info.index_buffer.handle(),
            index_buffer_offset: info.index_buffer.offset() + info.index_buffer_offset as u64,
            opaque: info.opaque,
            mesh_parts: info.mesh_parts,
            max_vertex: info.max_vertex,
        };

        let size = self
            .command_pool
            .device()
            .get_bottom_level_acceleration_structure_size(&core_info);
        let buffer = self
            .command_pool
            .global_buffer_allocator()
            .get_slice(
                &BufferInfo {
                    size: size.size,
                    usage: BufferUsage::ACCELERATION_STRUCTURE,
                    sharing_mode: QueueSharingMode::Exclusive,
                },
                MemoryUsage::GPUMemory,
                None,
            )
            .ok()?;

        let reset_scratch_bump_alloc: bool;
        if let Some(preallocated_scratch) =
            self.command_pool.acceleration_structure_scratch.as_ref()
        {
            // Does the required scratch fit into the entire preallocated scratch buffer?
            // If not, we need to create a one-off buffer.
            use_preallocated_scratch = use_preallocated_scratch
                && preallocated_scratch.handle(self.generation()).info().size
                    >= size.build_scratch_size;

            // Does the required scratch fit into the remaining preallocated scratch buffer space?
            // If not, we need to insert a barrier to make the entire space available again.
            let remaining_scratch_with_aligned_offset =
                preallocated_scratch.handle(self.generation()).info().size
                    - align_up_64(self.command_pool.acceleration_structure_scratch_offset, 256);
            reset_scratch_bump_alloc = use_preallocated_scratch
                && remaining_scratch_with_aligned_offset < size.build_scratch_size;
        } else {
            use_preallocated_scratch = false;
            reset_scratch_bump_alloc = false;
        }

        let mut _owned_scratch = Option::<TransientBufferSlice>::None;

        let (scratch, scratch_offset) = if use_preallocated_scratch {
            let preallocated_scratch: &TransientBufferSlice;
            let offset: u64;
            if reset_scratch_bump_alloc {
                self.command_pool.acceleration_structure_scratch_offset = 0;
                offset = size.build_scratch_size;
                preallocated_scratch = self
                    .command_pool
                    .acceleration_structure_scratch
                    .as_ref()
                    .unwrap();
                unsafe {
                    self.cmd_buffer_handle
                        .barrier(&[gpu::Barrier::BufferBarrier {
                            old_sync: BarrierSync::ACCELERATION_STRUCTURE_BUILD,
                            new_sync: BarrierSync::ACCELERATION_STRUCTURE_BUILD,
                            old_access: BarrierAccess::ACCELERATION_STRUCTURE_WRITE,
                            new_access: BarrierAccess::ACCELERATION_STRUCTURE_READ
                                | BarrierAccess::ACCELERATION_STRUCTURE_WRITE,
                            buffer: preallocated_scratch.handle(frame),
                            offset: preallocated_scratch.offset(),
                            length: preallocated_scratch.length(),
                            queue_ownership: None,
                        }]);
                }
            } else {
                offset = align_up_64(self.command_pool.acceleration_structure_scratch_offset, 256);
                self.command_pool.acceleration_structure_scratch_offset =
                    offset + size.build_scratch_size;
                preallocated_scratch = self
                    .command_pool
                    .acceleration_structure_scratch
                    .as_ref()
                    .unwrap();
            }
            (preallocated_scratch, offset)
        } else {
            _owned_scratch = Some(
                self.command_pool
                    .transient_buffer_allocator()
                    .get_slice(
                        &BufferInfo {
                            size: size.build_scratch_size,
                            usage: BufferUsage::ACCELERATION_STRUCTURE_BUILD | BufferUsage::STORAGE,
                            sharing_mode: QueueSharingMode::Exclusive,
                        },
                        MemoryUsage::GPUMemory,
                        self.generation(),
                        None,
                    )
                    .ok()?,
            );
            (_owned_scratch.as_ref().unwrap(), 0)
        };

        let acceleration_structure = unsafe {
            self.cmd_buffer_handle
                .create_bottom_level_acceleration_structure(
                    &core_info,
                    size.size,
                    buffer.handle(),
                    buffer.offset(),
                    scratch.handle(frame),
                    scratch.offset() + scratch_offset,
                )
        };

        Some(AccelerationStructure::new(
            acceleration_structure,
            buffer,
            self.command_pool.destroyer(),
        ))
    }

    pub fn create_top_level_acceleration_structure(
        &mut self,
        info: &super::rt::TopLevelAccelerationStructureInfo,
        mut use_preallocated_scratch: bool,
    ) -> Option<AccelerationStructure> {
        let frame = self.generation();

        let core_instances: SmallVec<[active_gpu_backend::AccelerationStructureInstance; 16]> =
            info.instances
                .iter()
                .map(|i| gpu::AccelerationStructureInstance {
                    acceleration_structure: i.acceleration_structure.handle(),
                    transform: i.transform.clone(),
                    front_face: i.front_face,
                    id: i.id,
                })
                .collect();

        let required_instances_buffer_size = self
            .command_pool
            .device()
            .get_top_level_instances_buffer_size(&core_instances);
        let instances_buffer_size = required_instances_buffer_size.max(16);

        let instances_buffer = self
            .command_pool
            .transient_buffer_allocator()
            .get_slice(
                &BufferInfo {
                    size: instances_buffer_size,
                    usage: BufferUsage::ACCELERATION_STRUCTURE_BUILD,
                    sharing_mode: QueueSharingMode::Exclusive,
                },
                MemoryUsage::MappableGPUMemory,
                self.generation(),
                None,
            )
            .ok()?;
        if required_instances_buffer_size < instances_buffer_size {
            unsafe {
                let ptr = instances_buffer.map(self.generation()).unwrap();
                std::ptr::write_bytes(
                    ptr as *mut u8,
                    0u8,
                    (instances_buffer_size - required_instances_buffer_size) as usize,
                );
            }
        }

        let instance_buffer_handle = instances_buffer.handle(self.generation());
        if required_instances_buffer_size != 0 {
            unsafe {
                self.cmd_buffer_handle.upload_top_level_instances(
                    &core_instances,
                    instance_buffer_handle,
                    instances_buffer.offset(),
                );
            }
        }

        let core_info = gpu::TopLevelAccelerationStructureInfo {
            instances_buffer: instance_buffer_handle,
            instances_buffer_offset: instances_buffer.offset(),
            instances_count: info.instances.len() as u32,
        };

        let size = self
            .command_pool
            .device()
            .get_top_level_acceleration_structure_size(&core_info);
        let buffer = self
            .command_pool
            .global_buffer_allocator()
            .get_slice(
                &BufferInfo {
                    size: size.size,
                    usage: BufferUsage::ACCELERATION_STRUCTURE,
                    sharing_mode: QueueSharingMode::Exclusive,
                },
                MemoryUsage::GPUMemory,
                None,
            )
            .ok()?;

        let reset_scratch_bump_alloc: bool;
        if let Some(preallocated_scratch) =
            self.command_pool.acceleration_structure_scratch.as_ref()
        {
            // Does the required scratch fit into the entire preallocated scratch buffer?
            // If not, we need to create a one-off buffer.
            use_preallocated_scratch = use_preallocated_scratch
                && preallocated_scratch.handle(self.generation()).info().size
                    >= size.build_scratch_size;

            // Does the required scratch fit into the remaining preallocated scratch buffer space?
            // If not, we need to insert a barrier to make the entire space available again.
            let remaining_scratch_with_aligned_offset =
                preallocated_scratch.handle(self.generation()).info().size
                    - align_up_64(self.command_pool.acceleration_structure_scratch_offset, 256);
            reset_scratch_bump_alloc = use_preallocated_scratch
                && remaining_scratch_with_aligned_offset < size.build_scratch_size;
        } else {
            use_preallocated_scratch = false;
            reset_scratch_bump_alloc = false;
        }

        let mut _owned_scratch = Option::<TransientBufferSlice>::None;

        let (scratch, scratch_offset) = if use_preallocated_scratch {
            let preallocated_scratch: &TransientBufferSlice;
            let offset: u64;
            if reset_scratch_bump_alloc {
                self.command_pool.acceleration_structure_scratch_offset = 0;
                offset = size.build_scratch_size;
                preallocated_scratch = self
                    .command_pool
                    .acceleration_structure_scratch
                    .as_ref()
                    .unwrap();
                unsafe {
                    self.cmd_buffer_handle
                        .barrier(&[gpu::Barrier::BufferBarrier {
                            old_sync: BarrierSync::ACCELERATION_STRUCTURE_BUILD,
                            new_sync: BarrierSync::ACCELERATION_STRUCTURE_BUILD,
                            old_access: BarrierAccess::ACCELERATION_STRUCTURE_WRITE,
                            new_access: BarrierAccess::ACCELERATION_STRUCTURE_READ
                                | BarrierAccess::ACCELERATION_STRUCTURE_WRITE,
                            buffer: preallocated_scratch.handle(frame),
                            offset: preallocated_scratch.offset(),
                            length: preallocated_scratch.length(),
                            queue_ownership: None,
                        }]);
                }
            } else {
                offset = align_up_64(self.command_pool.acceleration_structure_scratch_offset, 256);
                self.command_pool.acceleration_structure_scratch_offset =
                    offset + size.build_scratch_size;
                preallocated_scratch = self
                    .command_pool
                    .acceleration_structure_scratch
                    .as_ref()
                    .unwrap();
            }
            (preallocated_scratch, offset)
        } else {
            _owned_scratch = Some(
                self.command_pool
                    .transient_buffer_allocator()
                    .get_slice(
                        &BufferInfo {
                            size: size.build_scratch_size,
                            usage: BufferUsage::ACCELERATION_STRUCTURE_BUILD | BufferUsage::STORAGE,
                            sharing_mode: QueueSharingMode::Exclusive,
                        },
                        MemoryUsage::GPUMemory,
                        self.generation(),
                        None,
                    )
                    .ok()?,
            );
            (_owned_scratch.as_ref().unwrap(), 0)
        };

        let acceleration_structure = unsafe {
            self.cmd_buffer_handle
                .create_top_level_acceleration_structure(
                    &core_info,
                    size.size,
                    buffer.handle(),
                    buffer.offset(),
                    scratch.handle(frame),
                    scratch.offset() + scratch_offset,
                )
        };

        Some(AccelerationStructure::new(
            acceleration_structure,
            buffer,
            self.command_pool.destroyer(),
        ))
    }

    pub fn trace_ray(&mut self, width: u32, height: u32, depth: u32) {
        unsafe {
            self.cmd_buffer_handle.trace_ray(width, height, depth);
        }
    }

    pub fn begin_query(&mut self, query_index: u32) {
        let query_range = self.active_query_range.as_ref().unwrap();
        unsafe {
            self.cmd_buffer_handle
                .begin_query(query_range.query_index(query_index));
        }
    }

    pub fn end_query(&mut self, query_index: u32) {
        let query_range = self.active_query_range.as_ref().unwrap();
        unsafe {
            self.cmd_buffer_handle
                .end_query(query_range.query_index(query_index));
        }
    }

    #[inline(always)]
    pub fn generation(&self) -> u64 {
        self.command_pool.frame()
    }

    pub fn get_queries(&mut self, query_count: u32) -> Result<QueryRange, OutOfQueriesError> {
        let frame = self.generation();
        self.command_pool
            .query_allocator()
            .get_queries(frame, query_count)
    }
}

impl<'a> Drop for CommandBuffer<'a> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.command_pool.transient_buffer_allocator().flush_all();
        let cmd_buffer = unsafe { ManuallyDrop::take(&mut self.cmd_buffer_handle) };
        self.destroyer.destroy_command_buffer(cmd_buffer);
    }
}

pub enum StoreOp<'a> {
    Store,
    DontCare,
    Resolve(ResolveAttachment<'a>),
}

pub struct ResolveAttachment<'a> {
    pub view: &'a super::TextureView,
    pub mode: ResolveMode,
    pub texture_layout: TextureLayout,
}

pub struct RenderTarget<'a> {
    pub view: &'a super::TextureView,
    pub load_op: LoadOpColor,
    pub store_op: StoreOp<'a>,
    pub texture_layout: TextureLayout,
}

pub struct DepthStencilAttachment<'a> {
    pub view: &'a super::TextureView,
    pub load_op: LoadOpDepthStencil,
    pub store_op: StoreOp<'a>,
    pub texture_layout: TextureLayout,
}

#[derive(Clone)]
pub struct RenderPassBeginInfo<'a> {
    pub render_targets: &'a [RenderTarget<'a>],
    pub depth_stencil: Option<&'a DepthStencilAttachment<'a>>,
    pub resume_suspend: RenderPassResumeSuspend,
    pub query_range: Option<QueryRange>,
}
