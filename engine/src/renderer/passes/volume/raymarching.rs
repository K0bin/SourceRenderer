use crate::graphics::*;
use crate::renderer::asset::*;
use crate::renderer::render_path::RenderPassParameters;
use crate::renderer::renderer_resources::{HistoryResourceEntry, RendererResources};
use bytemuck::{Pod, Zeroable};
use sourcerenderer_core::{Matrix4, Vec2UI, Vec3, Vec3UI};
use std::sync::Arc;
use crate::asset::MaterialHandle;
use crate::renderer::drawable::RendererVolumeDrawable;
use crate::renderer::passes::volume::ibl::ImageBasedLightingTextures;

pub struct RaymarchingPass {
    pipeline: ComputePipelineHandle,
    sampler_repeat: Sampler,
    frame_id: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Zeroable, Pod)]
struct RayMarchParams {
    model: Matrix4,
    inv_model: Matrix4,
    f0: Vec3,
    sd: f32,
    g_phase: f32,
    increase_threshold: f32,
    diverge_strength: f32,
    volume_clamp_radius: f32,
    threshold: f32,
    frame_id: u32,
    sigma_scale: f32,
    _padding1: u32,
}

impl Default for RayMarchParams {
    fn default() -> Self {
        Self {
            model: Matrix4::IDENTITY,
            inv_model: Matrix4::IDENTITY,
            f0: Vec3::new(0.04f32, 0.04f32, 0.04f32),
            sd: 15.0,
            g_phase: 0.15,
            increase_threshold: 0.5,
            diverge_strength: 0.0,
            volume_clamp_radius: 0.45,
            threshold: 0.001,
            sigma_scale: 800.0,
            ..Zeroable::zeroed()
        }
    }
}

impl RaymarchingPass {
    pub const RAYMARCHING_TEXTURE_NAME: &'static str = "Raymarched";
    pub const BLANK_SSAO_TEXTURE_NAME: &'static str = "BlankSSAO";

    #[allow(unused)]
    pub fn new(
        device: &Arc<Device>,
        resources: &mut RendererResources,
        resolution: Vec2UI,
        assets: &RendererAssets,
        init_cmd_buffer: &mut CommandBuffer,
    ) -> Self {
        Self::create_textures(resources, resolution, init_cmd_buffer);

        resources.create_texture(
            Self::BLANK_SSAO_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::RGBA16Float,
                width: 8,
                height: 8,
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                usage: TextureUsage::SAMPLED | TextureUsage::COPY_DST,
                supports_srgb: false,
            },
            false,
        );
        let blank_ssao_texture = resources.access_texture(init_cmd_buffer, Self::BLANK_SSAO_TEXTURE_NAME, &BarrierTextureRange {
            base_mip_level: 0,
            base_array_layer: 0,
            mip_level_length: 1,
            array_layer_length: 1,
        }, BarrierSync::COPY, BarrierAccess::COPY_WRITE, TextureLayout::CopyDst, true, HistoryResourceEntry::Current);
        init_cmd_buffer.flush_barriers();
        init_cmd_buffer.copy_clear_texture(blank_ssao_texture.texture(), TextureSubresource { array_layer: 0, mip_level: 0 }, TextureLayout::CopyDst, [1.0f32.to_bits(); 4] );

        let shader_path = crate::renderer::shader_path!("volume_raymarch.comp");
        let pipeline = assets.request_compute_pipeline(PathPipelineShaderStage::empty_spec_consts(&shader_path));

        let sampler_repeat = device.create_sampler(&SamplerInfo {
            mag_filter: Filter::Linear,
            min_filter: Filter::Linear,
            mip_filter: Filter::Linear,
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mip_bias: 0.0,
            max_anisotropy: 0.0,
            compare_op: None,
            min_lod: 0.0,
            max_lod: None,
        }, Some("EnvMapSampler"));

        Self {
            pipeline,
            sampler_repeat,
            frame_id: 0,
        }
    }

    pub fn create_textures(resources: &mut RendererResources, resolution: Vec2UI, init_cmd_buffer: &mut CommandBuffer) {
        resources.create_texture(
            Self::RAYMARCHING_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::RGBA16Float,
                width: resolution.x,
                height: resolution.y,
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                usage: TextureUsage::STORAGE | TextureUsage::SAMPLED | TextureUsage::COPY_DST,
                supports_srgb: false,
            },
            true,
        );

        let history = resources.access_view(
            init_cmd_buffer,
            Self::RAYMARCHING_TEXTURE_NAME,
            BarrierSync::CLEAR,
            BarrierAccess::CLEAR_WRITE,
            TextureLayout::CopyDst,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Past,
        );

        init_cmd_buffer.flush_barriers();
        init_cmd_buffer.copy_clear_texture(history.texture(), TextureSubresource {
            mip_level: 0,
            array_layer: 0,
        }, TextureLayout::CopyDst, [0u32; 4]);
    }

    #[inline(always)]
    pub(super) fn is_ready(&self, assets: &RendererAssetsReadOnly<'_>) -> bool {
        assets.get_compute_pipeline(self.pipeline).is_some()
    }

    fn bind_material(cmd_buffer: &mut CommandBuffer, assets: &RendererAssetsReadOnly, material: MaterialHandle) {
        let material_opt = assets.get_material_opt(material);
        if material_opt.is_none() {
            cmd_buffer.bind_sampling_view(
                BindingFrequency::VeryFrequent,
                1u32,
                &assets.get_placeholder_texture_white().view,
                TextureLayout::Sampled,
            );
            cmd_buffer.bind_sampling_view(
                BindingFrequency::VeryFrequent,
                2u32,
                &assets.get_placeholder_texture_white().view,
                TextureLayout::Sampled,
            );
            cmd_buffer.bind_sampling_view(
                BindingFrequency::VeryFrequent,
                3u32,
                &assets.get_placeholder_texture_black().view,
                TextureLayout::Sampled,
            );
            return;
        }

        let material = material_opt.unwrap();
        match material {
            RendererMaterial::SimplePBR {
                albedo, roughness, metalness,
                albedo_color: _, roughness_factor: _, metalness_factor: _
            } => {
                let albedo_texture = albedo
                    .and_then(|t|
                        assets.get_texture_opt(t))
                    .unwrap_or(assets.get_placeholder_texture_white());

                cmd_buffer.bind_sampling_view(
                    BindingFrequency::VeryFrequent,
                    1u32,
                    &albedo_texture.view,
                    TextureLayout::Sampled,
                );

                let roughness_texture = roughness
                    .and_then(|t|
                        assets.get_texture_opt(t))
                    .unwrap_or(assets.get_placeholder_texture_white());

                cmd_buffer.bind_sampling_view(
                    BindingFrequency::VeryFrequent,
                    2u32,
                    &roughness_texture.view,
                    TextureLayout::Sampled,
                );

                let metalness_texture = metalness
                    .and_then(|t|
                        assets.get_texture_opt(t))
                    .unwrap_or(assets.get_placeholder_texture_black());

                cmd_buffer.bind_sampling_view(
                    BindingFrequency::VeryFrequent,
                    3u32,
                    &metalness_texture.view,
                    TextureLayout::Sampled,
                );
            },
            _ => panic!("Unexpected material"),
        }
    }

    pub fn execute(
        &mut self,
        cmd_buffer: &mut CommandBuffer,
        pass_params: &RenderPassParameters<'_>,
        camera: &TransientBufferSlice,
        ibl_textures: &ImageBasedLightingTextures,
    ) {
        cmd_buffer.clear_all_bindings(BindingFrequency::Frequent);
        cmd_buffer.clear_all_bindings(BindingFrequency::VeryFrequent);

        if !pass_params.resources.has_resource(ibl_textures.filtered_diffuse_environment_map_texture_name)
            || !pass_params.resources.has_resource(ibl_textures.filtered_specular_environment_map_teture_name)
        {
            return;
        }

        let mut lowest_threshold = f32::MAX;
        let mut lowest_threshold_drawable = Option::<&RendererVolumeDrawable>::None;
        for drawable in pass_params.scene.scene.volume_mesh_instances() {
            if drawable.min_threshold < lowest_threshold {
                lowest_threshold = drawable.min_threshold;
                lowest_threshold_drawable = Some(drawable);
            }
        }

        let Some(drawable) = lowest_threshold_drawable else { return; };

        let volume_texture = pass_params.assets.get_texture(drawable.volume_texture);
        let volume_texture_base_opt = volume_texture.view.texture();
        if volume_texture_base_opt.is_none() {
            log::error!("Could not load texture for volume geometry pass: {:?}", drawable.volume_texture);
            return;
        }
        let volume_texture_base = volume_texture_base_opt.unwrap();
        let volume_texture_info = volume_texture_base.info();
        let volume_texture_lod_extents = Vec3UI::new(
            (volume_texture_info.width >> drawable.texture_lod).max(1u32),
            (volume_texture_info.height >> drawable.texture_lod).max(1u32),
            (volume_texture_info.depth >> drawable.texture_lod).max(1u32),
        );

        let volume_texture_max = pass_params.assets.get_texture(drawable.volume_texture_max);
        let volume_texture_min = pass_params.assets.get_texture(drawable.volume_texture_min);

        cmd_buffer.begin_label("Raymarching pass");

        let output_uav = pass_params.resources.access_view(
            cmd_buffer,
            Self::RAYMARCHING_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_WRITE,
            TextureLayout::Storage,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );
        let env_map_diffuse = pass_params.resources.access_view(
            cmd_buffer,
            ibl_textures.filtered_diffuse_environment_map_texture_name,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo {
                array_layer_length: 6,
                ..Default::default()
            },
            HistoryResourceEntry::Current,
        );
        let env_specular_info =
            pass_params.resources.texture_info(ibl_textures.filtered_specular_environment_map_teture_name);
        let env_map_specular = pass_params.resources.access_view(
            cmd_buffer,
            ibl_textures.filtered_specular_environment_map_teture_name,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo {
                array_layer_length: 6,
                mip_level_length: env_specular_info.mip_levels,
                ..Default::default()
            },
            HistoryResourceEntry::Current,
        );
        let history_srv = pass_params.resources.access_view(
            cmd_buffer,
            Self::RAYMARCHING_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Past,
        );

        cmd_buffer.flush_barriers();

        let pipeline = pass_params
            .assets
            .get_compute_pipeline(self.pipeline)
            .unwrap();
        cmd_buffer.set_pipeline(PipelineBinding::Compute(&pipeline));

        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            0,
            &volume_texture.view,
            TextureLayout::Sampled,
        );
        cmd_buffer.bind_storage_view(
            BindingFrequency::VeryFrequent,
            6,
            output_uav.view(),
            TextureLayout::General,
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            7,
            &volume_texture_max.view,
            TextureLayout::Sampled,
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            8,
            &volume_texture_min.view,
            TextureLayout::Sampled,
        );

        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            4u32,
            env_map_diffuse.view(),
            TextureLayout::Sampled,
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            5u32,
            env_map_specular.view(),
            TextureLayout::Sampled,
        );
        cmd_buffer.bind_sampler(
            BindingFrequency::VeryFrequent,
            9u32,
            &self.sampler_repeat
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            10u32,
            history_srv.view(),
            TextureLayout::Sampled,
        );

        Self::bind_material(cmd_buffer, pass_params.assets, drawable.material_handle);

        cmd_buffer.finish_binding();

        let output_info = output_uav.texture().info();

        let mut model_matrix = drawable.transform.into();
        model_matrix *= Matrix4::from_scale(Vec3::new(
            (volume_texture_info.width as f32) / (volume_texture_lod_extents.x as f32),
            (volume_texture_info.height as f32) / (volume_texture_lod_extents.y as f32),
            (volume_texture_info.depth as f32) / (volume_texture_lod_extents.z as f32),
        ));

        cmd_buffer.set_push_constant_data(&[RayMarchParams {
            model: model_matrix,
            inv_model: model_matrix.inverse(),
            threshold: drawable.min_threshold,
            frame_id: (self.frame_id % (u32::MAX as u64)) as u32,
            ..Default::default()
        }]);

        cmd_buffer.dispatch(
            (output_info.width + 7) / 8,
            (output_info.height + 7) / 8,
            1,
        );
        std::mem::drop(output_uav);

        cmd_buffer.end_label();

        self.frame_id += 1;
    }
}
