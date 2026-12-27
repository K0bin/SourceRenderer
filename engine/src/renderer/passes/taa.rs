use std::cell::Ref;
use std::sync::Arc;

use sourcerenderer_core::{Vec2, Vec2UI};

use crate::graphics::*;
use crate::renderer::asset::{
    ComputePipelineHandle, PathPipelineShaderStage, RendererAssets, RendererAssetsReadOnly,
};
use crate::renderer::render_path::RenderPassParameters;
use crate::renderer::renderer_resources::{HistoryResourceEntry, RendererResources, TextureAccessor};

pub(crate) fn scaled_halton_point(width: u32, height: u32, index: u32) -> Vec2 {
    let width_frac = 1.0f32 / (width as f32 * 0.5f32);
    let height_frac = 1.0f32 / (height as f32 * 0.5f32);
    let mut halton_point = halton_point(index);
    halton_point.x *= width_frac;
    halton_point.y *= height_frac;
    halton_point
}

pub(crate) fn halton_point(index: u32) -> Vec2 {
    Vec2::new(
        halton_sequence(index, 2) - 0.5f32,
        halton_sequence(index, 3) - 0.5f32,
    )
}

pub(crate) fn halton_sequence(mut index: u32, base: u32) -> f32 {
    let mut f = 1.0f32;
    let mut r = 0.0f32;

    while index > 0 {
        f /= base as f32;
        r += f * (index as f32 % (base as f32));
        index = (index as f32 / (base as f32)).floor() as u32;
    }

    r
}

pub struct TAAPass {
    pipeline: ComputePipelineHandle,
}

impl TAAPass {
    pub const TAA_TEXTURE_NAME: &'static str = "TAAOuput";

    #[allow(unused)]
    pub fn new(
        resolution: Vec2UI,
        resources: &mut RendererResources,
        assets: &RendererAssets,
        visibility_buffer: bool,
    ) -> Self {
        let shader_path = if !visibility_buffer {
            crate::renderer::shader_path!("taa.comp")
        } else {
            crate::renderer::shader_path!("taa_vis_buf.comp")
        };
        let pipeline = assets.request_compute_pipeline(PathPipelineShaderStage::empty_spec_consts(&shader_path));

        let texture_info = TextureInfo {
            dimension: TextureDimension::Dim2D,
            format: Format::RGBA8UNorm,
            width: resolution.x,
            height: resolution.y,
            depth: 1,
            mip_levels: 1,
            array_length: 1,
            samples: SampleCount::Samples1,
            usage: TextureUsage::SAMPLED | TextureUsage::STORAGE,
            supports_srgb: false,
        };
        resources.create_texture(Self::TAA_TEXTURE_NAME, &texture_info, true);

        // TODO: Clear history texture

        Self { pipeline }
    }

    #[inline(always)]
    pub(super) fn is_ready(&self, assets: &RendererAssetsReadOnly<'_>) -> bool {
        assets.get_compute_pipeline(self.pipeline).is_some()
    }

    pub fn execute(
        &mut self,
        cmd_buf: &mut CommandBuffer,
        pass_params: &RenderPassParameters<'_>,
        input_name: &str,
        depth_name: &str,
        motion_name: Option<&str>,
        visibility_buffer: bool,
    ) {
        cmd_buf.begin_label("TAA pass");

        let mut batch = cmd_buf.barrier_batch();

        let output_srv = pass_params.resources.access_view(
            &mut batch,
            input_name,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let taa_uav = pass_params.resources.access_view(
            &mut batch,
            Self::TAA_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_WRITE,
            TextureLayout::Storage,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let taa_history_srv = pass_params.resources.access_view(
            &mut batch,
            Self::TAA_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Past,
        );

        let mut motion_srv = Option::<TextureAccessor>::None;
        let mut id_view = Option::<TextureAccessor>::None;
        let mut barycentrics_view = Option::<TextureAccessor>::None;
        if !visibility_buffer {
            motion_srv = Some(pass_params.resources.access_view(
                &mut batch,
                motion_name.unwrap(),
                BarrierSync::COMPUTE_SHADER,
                BarrierAccess::SAMPLING_READ,
                TextureLayout::Sampled,
                false,
                &TextureViewInfo::default(),
                HistoryResourceEntry::Current,
            ));
        } else {
            id_view = Some(pass_params.resources.access_view(
                &mut batch,
                super::modern::VisibilityBufferPass::PRIMITIVE_ID_TEXTURE_NAME,
                BarrierSync::COMPUTE_SHADER,
                BarrierAccess::STORAGE_READ,
                TextureLayout::Storage,
                false,
                &TextureViewInfo::default(),
                HistoryResourceEntry::Current,
            ));
            barycentrics_view = Some(pass_params.resources.access_view(
                &mut batch,
                super::modern::VisibilityBufferPass::BARYCENTRICS_TEXTURE_NAME,
                BarrierSync::COMPUTE_SHADER,
                BarrierAccess::STORAGE_READ,
                TextureLayout::Storage,
                false,
                &TextureViewInfo::default(),
                HistoryResourceEntry::Current,
            ));
        }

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
        std::mem::drop(batch);

        let pipeline = pass_params
            .assets
            .get_compute_pipeline(self.pipeline)
            .unwrap();
        cmd_buf.set_pipeline(PipelineBinding::Compute(&pipeline));
        cmd_buf.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            0,
            output_srv.view(),
            TextureLayout::Sampled,
        );
        cmd_buf.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            1,
            taa_history_srv.view(),
            TextureLayout::Sampled,
        );
        cmd_buf.bind_storage_view(BindingFrequency::VeryFrequent, 2, taa_uav.view(), TextureLayout::Storage);
        cmd_buf.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            3,
            depth_srv.view(),
            TextureLayout::Sampled,
        );
        if !visibility_buffer {
            cmd_buf.bind_sampling_view(
                BindingFrequency::VeryFrequent,
                4,
                motion_srv.unwrap().view(),
                TextureLayout::Sampled,
            );
        } else {
            cmd_buf.bind_storage_view(BindingFrequency::VeryFrequent, 4, &id_view.unwrap().view(), TextureLayout::Storage);
            cmd_buf.bind_storage_view(
                BindingFrequency::VeryFrequent,
                5,
                barycentrics_view.unwrap().view(),
                TextureLayout::Sampled,
            );
        }
        cmd_buf.finish_binding();

        let info = taa_uav.texture().info();
        cmd_buf.dispatch((info.width + 7) / 8, (info.height + 7) / 8, 1);
        cmd_buf.end_label();
    }
}
