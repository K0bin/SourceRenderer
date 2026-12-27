use std::sync::Arc;
use bytemuck::{Pod, Zeroable};
use crate::graphics::*;
use crate::renderer::asset::*;
use crate::renderer::render_path::RenderPassParameters;
use crate::renderer::renderer_resources::{HistoryResourceEntry, RendererResources};
use rand::random;
use sourcerenderer_core::{Vec2UI, Vec4};

pub struct SsaoPass {
    pipeline: ComputePipelineHandle,
    kernel: Arc<BufferSlice>,
    blur_pipeline: ComputePipelineHandle,
    noise_texture_view: Arc<TextureView>,
    noise_sampler: Arc<Sampler>,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Zeroable, Pod)]
struct PushConsts {
    radius: f32,
    bias: f32,
    _padding0: u32,
    _padding1: u32,
}

fn lerp(a: f32, b: f32, f: f32) -> f32 {
    a + f * (b - a)
}

impl SsaoPass {
    pub const SSAO_TEXTURE_NAME: &'static str = "SSAO";

    #[allow(unused)]
    pub fn new(
        device: &Arc<Device>,
        resources: &mut RendererResources,
        assets: &RendererAssets,
        resolution: Vec2UI,
        visibility_buffer: bool,
    ) -> Self {
        Self::create_textures(resources, resolution);
        let noise_texture_view = Self::create_noise_texture(device, 4u32);

        let noise_sampler = device.create_sampler(
            &SamplerInfo {
                min_filter: Filter::Nearest,
                mag_filter: Filter::Nearest,
                mip_filter: Filter::Nearest,
                address_mode_u: AddressMode::Repeat,
                address_mode_v: AddressMode::Repeat,
                address_mode_w: AddressMode::Repeat,
                mip_bias: 0.0f32,
                max_anisotropy: 0.0f32,
                compare_op: None,
                min_lod: 0.0f32,
                max_lod: None,
            },
            None,
        );

        let shader_path = crate::renderer::shader_path!("ssao.comp");
        let pipeline = assets.request_compute_pipeline(PathPipelineShaderStage::empty_spec_consts(&shader_path));

        // TODO: Clear history texture

        let kernel = Self::create_hemisphere(device, 64u32);

        let blur_shader_path = if !visibility_buffer {
            crate::renderer::shader_path!("ssao_blur.comp")
        } else {
            crate::renderer::shader_path!("ssao_blur_vis_buf.comp")
        };
        let blur_pipeline = assets.request_compute_pipeline(PathPipelineShaderStage::empty_spec_consts(&blur_shader_path));

        Self {
            pipeline,
            kernel,
            blur_pipeline,
            noise_texture_view,
            noise_sampler: Arc::new(noise_sampler),
        }
    }

    pub fn create_textures(resources: &mut RendererResources, resolution: Vec2UI) {
        resources.create_texture(
            Self::SSAO_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::R16Float,
                width: resolution.x / 2,
                height: resolution.y / 2,
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                usage: TextureUsage::STORAGE | TextureUsage::SAMPLED | TextureUsage::COPY_DST,
                supports_srgb: false,
            },
            true,
        );
    }

    fn create_hemisphere(device: &Arc<Device>, samples: u32) -> Arc<BufferSlice> {
        let mut ssao_kernel = Vec::<Vec4>::with_capacity(samples as usize);
        const BIAS: f32 = 0.15f32;
        for i in 0..samples {
            let mut sample = Vec4::new(
                (random::<f32>() - BIAS) * 2.0f32 - (1.0f32 - BIAS),
                (random::<f32>() - BIAS) * 2.0f32 - (1.0f32 - BIAS),
                random::<f32>(),
                0.0f32,
            );
            sample = sample.normalize();
            sample *= random::<f32>();
            let mut scale = (i as f32) / (samples as f32);
            scale = lerp(0.1f32, 1.0f32, scale * scale);
            sample *= scale;
            ssao_kernel.push(sample);
        }

        let buffer = device
            .create_buffer(
                &BufferInfo {
                    size: std::mem::size_of_val(&ssao_kernel[..]) as u64,
                    usage: BufferUsage::INITIAL_COPY | BufferUsage::CONSTANT,
                    sharing_mode: QueueSharingMode::Exclusive,
                },
                MemoryUsage::GPUMemory,
                Some("SSAOKernel"),
            )
            .unwrap();

        device.init_buffer(&ssao_kernel[..], &buffer, 0).unwrap();
        buffer
    }

    fn create_noise_texture(device: &Arc<Device>, size: u32) -> Arc<TextureView> {
        let mut noise = Vec::<Vec4>::with_capacity((size * size) as usize);

        for _i in 0..size * size {
            noise.push(Vec4::new(
                random::<f32>() * 2.0f32 - 1.0f32,
                random::<f32>() * 2.0f32 - 1.0f32,
                random::<f32>() * 2.0f32 - 1.0f32,
                random::<f32>() * 2.0f32 - 1.0f32,
            ));
        }

        noise.shrink_to_fit();
        let boxed_data = noise.into_boxed_slice();

        let noise_texture = device
            .create_texture(
                &TextureInfo {
                    dimension: TextureDimension::Dim2D,
                    format: Format::RGBA16Float,
                    width: size,
                    height: size,
                    depth: 1,
                    mip_levels: 1,
                    array_length: 1,
                    samples: SampleCount::Samples1,
                    usage: TextureUsage::STORAGE
                        | TextureUsage::SAMPLED
                        | TextureUsage::INITIAL_COPY,
                    supports_srgb: false,
                },
                Some("SSAONoise"),
            )
            .unwrap();

        device
            .init_texture_box(boxed_data, &noise_texture, 0u32, 0u32)
            .unwrap();

        let noise_texture_view = device.create_texture_view(
            &noise_texture,
            &TextureViewInfo::default(),
            Some("SSAONoiseView"),
        );

        noise_texture_view
    }

    #[inline(always)]
    pub(in crate::renderer::passes) fn is_ready(&self, assets: &RendererAssetsReadOnly<'_>) -> bool {
        assets.get_compute_pipeline(self.pipeline).is_some()
            && assets.get_compute_pipeline(self.blur_pipeline).is_some()
    }

    pub fn execute(
        &mut self,
        cmd_buffer: &mut CommandBuffer,
        pass_params: &RenderPassParameters<'_>,
        depth_name: &str,
        view_space_normals_name: &str,
        small_scale: bool,
    ) {
        cmd_buffer.clear_all_bindings(BindingFrequency::Frequent);
        cmd_buffer.clear_all_bindings(BindingFrequency::VeryFrequent);

        let mut batch = cmd_buffer.barrier_batch();

        let ssao_uav = pass_params.resources.access_view(
            &mut batch,
            Self::SSAO_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_WRITE,
            TextureLayout::Storage,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let depth_srv = pass_params.resources.access_view(
            &mut batch,
            depth_name,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let view_space_normals_srv = pass_params.resources.access_view(
            &mut batch,
            view_space_normals_name,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        std::mem::drop(batch);

        cmd_buffer.begin_label("SSAO pass");
        let pipeline = pass_params
            .assets
            .get_compute_pipeline(self.pipeline)
            .unwrap();
        cmd_buffer.set_pipeline(PipelineBinding::Compute(&pipeline));
        cmd_buffer.bind_uniform_buffer(
            BindingFrequency::VeryFrequent,
            0,
            BufferRef::Regular(&self.kernel),
            0,
            WHOLE_BUFFER,
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            1,
            &self.noise_texture_view,
            TextureLayout::Sampled,
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            2,
            depth_srv.view(),
            TextureLayout::Sampled,
        );
        cmd_buffer.bind_storage_view(BindingFrequency::VeryFrequent, 3, ssao_uav.view(), TextureLayout::Storage);
        cmd_buffer.bind_sampler(
            BindingFrequency::VeryFrequent,
            4,
            &self.noise_sampler,
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            5,
            view_space_normals_srv.view(),
            TextureLayout::Sampled,
        );
        cmd_buffer.set_push_constant_data(&[if small_scale {
            PushConsts {
                radius: 0.3,
                bias: 0.025,
                ..Zeroable::zeroed()
            }
        } else {
            PushConsts {
                radius: 0.8,
                bias: 0.025,
                ..Zeroable::zeroed()
            }
        }]);
        cmd_buffer.finish_binding();
        let ssao_info = ssao_uav.texture().info();
        cmd_buffer.dispatch(
            (ssao_info.width + 7) / 8,
            (ssao_info.height + 7) / 8,
            ssao_info.depth,
        );

        std::mem::drop(ssao_uav);

        cmd_buffer.end_label();
    }

    pub fn clear(
        cmd_buffer: &mut CommandBuffer,
        pass_params: &RenderPassParameters<'_>,
    ) {
        cmd_buffer.clear_all_bindings(BindingFrequency::Frequent);
        cmd_buffer.clear_all_bindings(BindingFrequency::VeryFrequent);

        let mut batch = cmd_buffer.barrier_batch();
        let ssao = pass_params.resources.access_texture(
            &mut batch,
            Self::SSAO_TEXTURE_NAME,
            &BarrierTextureRange::default(),
            BarrierSync::COPY,
            BarrierAccess::COPY_WRITE,
            TextureLayout::CopyDst,
            true,
            HistoryResourceEntry::Current,
        );
        std::mem::drop(batch);
        cmd_buffer.copy_clear_texture(ssao.texture(), TextureSubresource { array_layer: 0, mip_level: 0 }, TextureLayout::CopyDst, [f32::to_bits(1.0f32); 4]);
    }
}
