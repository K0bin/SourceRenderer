use sourcerenderer_core::Vec2UI;

use super::taa::TAAPass;
use crate::graphics::*;
use crate::renderer::asset::*;
use crate::renderer::render_path::RenderPassParameters;
use crate::renderer::renderer_resources::{HistoryResourceEntry, RendererResources};

const USE_CAS: bool = true;

pub struct SharpenPass {
    pipeline: ComputePipelineHandle,
}

impl SharpenPass {
    pub const SHAPENED_TEXTURE_NAME: &'static str = "Sharpened";

    #[allow(unused)]
    pub fn new(
        resolution: Vec2UI,
        resources: &mut RendererResources,
        assets: &RendererAssets,
    ) -> Self {
        let shader_path = if !USE_CAS {
            crate::renderer::shader_path!("sharpen.comp")
        } else {
            crate::renderer::shader_path!("cas.comp")
        };
        let pipeline = assets.request_compute_pipeline(PathPipelineShaderStage::empty_spec_consts(&shader_path));

        resources.create_texture(
            Self::SHAPENED_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::RGBA8UNorm,
                width: resolution.x,
                height: resolution.y,
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                usage: TextureUsage::STORAGE
                    | TextureUsage::COPY_SRC
                    | TextureUsage::RENDER_TARGET
                    | TextureUsage::SAMPLED,
                supports_srgb: false,
            },
            false,
        );

        Self { pipeline }
    }

    #[inline(always)]
    pub(super) fn is_ready(&self, assets: &RendererAssetsReadOnly<'_>) -> bool {
        assets.get_compute_pipeline(self.pipeline).is_some()
    }

    pub fn execute(
        &mut self,
        cmd_buffer: &mut CommandBuffer,
        pass_params: &RenderPassParameters<'_>,
    ) {
        let mut batch = cmd_buffer.barrier_batch();
        let input_image_uav = pass_params.resources.access_view(
            &mut batch,
            TAAPass::TAA_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_READ,
            TextureLayout::Storage,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let sharpen_uav = pass_params.resources.access_view(
            &mut batch,
            Self::SHAPENED_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_WRITE,
            TextureLayout::Storage,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );
        std::mem::drop(batch);

        cmd_buffer.begin_label("Sharpening pass");

        let pipeline = pass_params
            .assets
            .get_compute_pipeline(self.pipeline)
            .unwrap();
        cmd_buffer.set_pipeline(PipelineBinding::Compute(&pipeline));
        let sharpen_setup_ubo = cmd_buffer
            .upload_dynamic_data(pass_params.device, &[0.3f32], BufferUsage::CONSTANT)
            .unwrap();
        cmd_buffer.bind_uniform_buffer(
            BindingFrequency::VeryFrequent,
            2,
            BufferRef::Transient(&sharpen_setup_ubo),
            0,
            WHOLE_BUFFER,
        );
        cmd_buffer.bind_storage_view(BindingFrequency::VeryFrequent, 0, input_image_uav.view(), TextureLayout::Storage);
        cmd_buffer.bind_storage_view(BindingFrequency::VeryFrequent, 1, sharpen_uav.view(), TextureLayout::Storage);
        cmd_buffer.finish_binding();

        let info = sharpen_uav.texture().info();
        cmd_buffer.dispatch((info.width + 7) / 8, (info.height + 7) / 8, 1);
        cmd_buffer.end_label();
    }
}
